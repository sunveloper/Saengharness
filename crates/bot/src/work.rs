//! `!work`: Azure DevOps daily work, fully automatic (docs/daily-work.md). Polls the cards
//! assigned to the owner, and for every card in one of `AZDO_AUTO_STATES` that the allow-listed
//! creator opened: moves it to In Progress, cuts a branch, lets the backend implement it,
//! commits, pushes, merges into the base branch, links the commit under Related Work and moves it
//! to Code Review. It then watches the card: Done ends it, Impediment sends it back through the
//! same loop (up to `AZDO_MAX_ATTEMPTS`).

pub mod approval;
pub mod azdo;
pub mod board;
pub mod board_sync;
pub mod branch;
pub mod git;
pub mod host;
pub mod prompt;
pub mod wrapper;

use common::config::keys::{self, FloatKey, IntKey, ListKey, StrKey};
use common::store::Db;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use chrono::{Datelike, NaiveDateTime, NaiveTime};
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use tokio::task::JoinHandle;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use crate::card_job::{LoopSwitch, TurnOutcome};
use crate::out::edit_queue::EditQueue;
use crate::out::{DISCORD_CHUNK_SIZE, Edit, File, Message, MessageRef, chunk_text};
use crate::router::Click;
use crate::t;
use approval::{Approval, Verb};
use azdo::{Azdo, AzdoConfig, AzdoError, Comment, WorkItem, WorkPlanGroup};
use branch::BranchConfig;

pub const KIND: &str = "work";

/// INFO line when the parent reaches a prompt or details file by title only (no card text).
fn log_parent_title(parent: &WorkItem, kids: &[(WorkItem, Vec<Comment>)]) {
    let real: Vec<(WorkItem, Vec<Comment>)> = kids
        .iter()
        .filter(|(c, _)| c.id != parent.id)
        .cloned()
        .collect();
    if prompt::parent_title_only(&real) {
        let ids: Vec<i64> = real.iter().map(|(c, _)| c.id).collect();
        tracing::info!(parent = parent.id, children = ?ids, "work: parent reduced to title");
    }
}

/// How many times a turn's own question is answered bot-side before the card parks for the owner
/// (owner 2026-11-20).
const GATE_AUTO_ROUNDS: u32 = 3;

/// The card branch is being edited.
pub const IMPLEMENTING: &str = "implementing";
/// Merged into the base branch, waiting on the reviewer (Done or Impediment).
pub const CODES_REVIEW: &str = "codes_review";
/// Merged and pushed; waiting for the deploy pipeline's stage before Code Review
/// (docs/designs/work-deploy-gate.md). `sha` = commit, `note` = merge sha.
pub const DEPLOYING: &str = "deploying";
/// The card does not say enough to change code yet (owner 2026-11-20): the poll looks again
/// when the card's `rev` or its newest comment changes.
pub const WAITING_DETAILS: &str = "waiting_details";
/// The turn ended with a `SAENGHARNESS_GATE` line: the owner's answer in the card's thread resumes it.
pub const WAITING_ANSWER: &str = "waiting_answer";
/// The turn failed with a provider auth error (docs/designs/llm-auth-expired.md D4): `note` =
/// the provider; `watch_waits` resumes the card once a new key for it is saved.
pub const WAITING_KEY: &str = "waiting_key";
/// The reviewer marked the card Done.
pub const DONE: &str = "done";
pub const FAILED: &str = "failed";
/// The card left the assigned/open set before any work started.
pub const STALE: &str = "stale";

/// A row in one of these states is worked on again once its AzDO `rev` changes.
const RETRYABLE: [&str; 2] = [STALE, FAILED];
/// Rows that turn [`STALE`] once the card leaves the assigned/open set.
const STALEABLE: [&str; 1] = [FAILED];

/// Rank turns run in synthetic channels from here up, one per batch, never a real Discord id.
pub const RANK_CHANNEL_BASE: u64 = 9_000_000_000_000_000_000;
/// A diff longer than this goes as a file attachment.
const INLINE_DIFF_MAX: usize = 1500;
const STATUS_ROWS: usize = 20;
/// `note` of a parked card: the reason, or the gate JSON.
const NOTE_MAX_CHARS: usize = 1000;
/// The owner's reply is cut at this many chars before it reaches the prompt.
const ANSWER_MAX_CHARS: usize = 4000;

pub const SCHEMA: &str = "CREATE TABLE azdo_work_items (
    work_item_id INTEGER PRIMARY KEY,
    rev INTEGER NOT NULL,
    title TEXT NOT NULL,
    work_item_type TEXT NOT NULL,
    status TEXT NOT NULL,
    thread_id INTEGER,
    plan_message_id INTEGER,
    plan TEXT,
    branch_name TEXT,
    note TEXT,
    created_at REAL NOT NULL,
    updated_at REAL NOT NULL
);
CREATE TABLE branch_seq (
    day TEXT NOT NULL,
    scope TEXT NOT NULL,
    seq INTEGER NOT NULL,
    PRIMARY KEY (day, scope)
);
CREATE TABLE work_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    poll_enabled INTEGER NOT NULL
);";

/// Appended to `bot::MIGRATIONS` after [`SCHEMA`]: the auto loop's columns.
pub const AUTO_SCHEMA: &str = "ALTER TABLE azdo_work_items ADD COLUMN sha TEXT;
ALTER TABLE azdo_work_items ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0;
ALTER TABLE azdo_work_items ADD COLUMN last_comment_id INTEGER NOT NULL DEFAULT 0;";

/// Appended to `bot::MIGRATIONS` after [`AUTO_SCHEMA`] (docs/designs/work-now-approval.md): the
/// `!work now` approval cards, one per parent, and the group a row was approved in.
pub const APPROVAL_SCHEMA: &str = "CREATE TABLE azdo_work_approvals (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    parent_id INTEGER NOT NULL,
    child_ids TEXT NOT NULL,
    channel_id INTEGER,
    message_id INTEGER,
    status TEXT NOT NULL,
    title TEXT,
    instructions TEXT,
    created_at REAL NOT NULL,
    updated_at REAL NOT NULL
);
CREATE INDEX azdo_work_approvals_parent ON azdo_work_approvals (parent_id, status);
ALTER TABLE azdo_work_items ADD COLUMN group_id INTEGER;";

/// Appended to `bot::MIGRATIONS` (docs/designs/work-sprint-batch.md): one `!work now` summary per
/// sprint, its approval cards in order (JSON) and the run-all state.
pub const BATCH_SCHEMA: &str = "CREATE TABLE azdo_work_batches (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    sprint_path TEXT NOT NULL,
    sprint_name TEXT NOT NULL,
    approval_ids TEXT NOT NULL,
    lines TEXT NOT NULL,
    channel_id INTEGER,
    message_id INTEGER,
    status TEXT NOT NULL,
    current_approval INTEGER,
    stop_reason TEXT,
    created_at REAL NOT NULL,
    updated_at REAL NOT NULL
);
CREATE INDEX azdo_work_batches_sprint ON azdo_work_batches (sprint_path, status);";

/// Appended to `bot::MIGRATIONS` (docs/designs/work-batch-pick.md D1): the picked approvals (JSON,
/// NULL = all), the child filter (`bug`, NULL = all) and the posted cards with their bug counts
/// (JSON, the select labels).
pub const BATCH_PICK_SCHEMA: &str = "ALTER TABLE azdo_work_batches ADD COLUMN selected TEXT;
ALTER TABLE azdo_work_batches ADD COLUMN child_filter TEXT;
ALTER TABLE azdo_work_batches ADD COLUMN cards TEXT;";

// ── Config ────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct Config {
    pub azdo: AzdoConfig,
    pub branch: BranchConfig,
    /// One rank turn.
    pub rank_timeout: Duration,
    pub impl_timeout: Duration,
    pub repo_path: String,
    /// Azure Repos repository name, for the commit link (`Related Work`).
    pub repo_name: String,
    pub scope_path: String,
    /// `AZDO_SCOPE_MAP` `(key lowercased, path)` in map order; empty = every card uses `scope_path`.
    pub scope_map: Vec<(String, String)>,
    /// Where the project's documents live when they sit outside `repo_path` (the wrapper repo).
    /// Empty = the prompt has no `<project_docs>` block.
    pub docs_path: String,
    pub base_branch: String,
    pub backend: String,
    pub poll_seconds: u64,
    pub max_cards: usize,
    pub settle: Duration,
    pub settle_max: Duration,
    /// States the auto loop starts work on (`New` by default).
    pub auto_states: Vec<String>,
    pub in_progress_state: String,
    pub code_review_state: String,
    /// Deploy gate (docs/designs/work-deploy-gate.md): AzDO pipeline definition id; 0 = off.
    pub deploy_pipeline_id: i64,
    /// Stage (or job) of that pipeline that must succeed before Code Review.
    pub deploy_stage: String,
    /// Interval of [`Work::deploy_loop`].
    pub deploy_poll_seconds: u64,
    /// Cancel the card's own build once the gate passes it (docs/designs/work-deploy-cancel.md).
    pub deploy_cancel_after_pass: bool,
    /// `(field ref name, value)` written with the Code Review state on bug children (gate on).
    pub review_fields: Vec<(String, String)>,
    pub done_state: String,
    pub impediment_states: Vec<String>,
    pub max_attempts: i64,
    /// Empty = any card assigned to the owner. Otherwise only cards this e-mail created.
    pub auto_creator: String,
    /// Owner 2026-11-20: one triage turn decides whether the card says enough to change code.
    pub assess_details: bool,
    /// Owner 2026-11-20: post every prompt the bot sends into the thread before it runs.
    pub show_prompt: bool,
    /// Owner 2026-11-20: answer a turn's own question with another turn instead of parking.
    pub auto_answer: bool,
    /// ROADMAP3 M1: `AZDO_COMMIT_SUBJECT_FORMAT` ([`prompt::commit_subject`]).
    pub commit_subject_format: String,
    /// ROADMAP3 M1: fix turns after the target repo's hook rejects the commit or push (0..3).
    pub commit_fix_rounds: i64,
    /// docs/designs/work-merge-conflict.md: LLM fix turns on a rebase conflict (0..3).
    pub conflict_fix_rounds: i64,
    /// W12: one `sync_docs::PROMPT` turn after the implementation, before the commit.
    pub sync_docs_turn: bool,
    /// W13: delete a card's thread once `watch_reviews` sees it Done (a group: its last child).
    pub delete_thread_on_done: bool,
    /// W18: one poll's 2+ automatic parents run as one batch ([`Work::run_parent_batch`]).
    pub batch_parents: bool,
    /// ROADMAP3 M4: fetch + ff-only pull of every workspace repo before a card ([`git::sync_workspace`]).
    pub sync_wrapper_repos: bool,
    /// docs/designs/work-wrapper-commit.md: commit + push the card's wrapper files after the merge.
    pub commit_wrapper: bool,
    /// docs/designs/work-sprint-one-thread.md: the sprint batch runs every card as one parent batch.
    pub batch_sprint_one_thread: bool,
    pub work_hours: String,
    /// Monday = 0.
    pub work_days: Vec<u32>,
    pub utc_offset: f64,
    pub autostart: bool,
    /// `!work sync` scopes `"<Project>/<Team>"`; empty = `project` + `team` (docs/work-board.md).
    pub sync_scopes: Vec<String>,
    /// Whose cards `!work sync` mirrors; set-but-empty = `assignee`; empty = refuse.
    pub sync_assignee: String,
    /// The field the board sums per column and row.
    pub sync_sum_field: String,
}

impl Config {
    pub fn from_settings(s: &common::config::Settings) -> Self {
        let text = |key: StrKey| {
            s.get(key)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| key.default.to_owned())
        };
        let list = |key: ListKey| -> Vec<String> {
            s.list(key)
                .into_iter()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
                .collect()
        };
        let secs = |key: FloatKey, min: f64| Duration::from_secs_f64(s.float(key, min));
        let int = |key: IntKey, min: i64, max: i64| s.int(key, min, max);
        let date_format = text(keys::AZDO_BRANCH_DATE_FORMAT);
        let date_format = if branch::valid_date_format(&date_format) {
            date_format
        } else {
            tracing::warn!(value = %date_format, reason = "bad strftime", "work: AZDO_BRANCH_DATE_FORMAT fallback");
            branch::DEFAULT_DATE_FORMAT.to_owned()
        };
        let mut type_map = branch::parse_type_map(&text(keys::AZDO_BRANCH_TYPE_MAP));
        if type_map.is_empty() {
            type_map = branch::parse_type_map(keys::AZDO_BRANCH_TYPE_MAP.default);
        }
        let raw_backend = text(keys::AZDO_BACKEND);
        let backend = crate::prompt_eval::canonical_backend(&raw_backend).unwrap_or_else(|| {
            tracing::warn!(value = %raw_backend, reason = "unknown backend", "work: AZDO_BACKEND fallback");
            crate::backends::ANVIL.to_owned()
        });
        let work_days = parse_work_days(&text(keys::AZDO_WORK_DAYS));
        let mut auto_states = list(keys::AZDO_AUTO_STATES);
        if auto_states.is_empty() {
            auto_states = keys::AZDO_AUTO_STATES
                .default
                .iter()
                .map(|s| (*s).to_owned())
                .collect();
        }
        Self {
            azdo: AzdoConfig {
                org_url: text(keys::AZDO_ORG_URL).trim_end_matches('/').to_owned(),
                project: text(keys::AZDO_PROJECT),
                team: text(keys::AZDO_TEAM),
                pat: text(keys::AZDO_PAT),
                api_version: text(keys::AZDO_API_VERSION),
                iteration_path: text(keys::AZDO_ITERATION_PATH),
                assignee: text(keys::AZDO_ASSIGNEE),
                http_timeout: secs(keys::AZDO_HTTP_TIMEOUT_S, 5.0),
                retry_unit: Duration::from_secs(1),
            },
            branch: BranchConfig {
                format: text(keys::AZDO_BRANCH_FORMAT),
                seq_scope: text(keys::AZDO_BRANCH_SEQ_SCOPE),
                ticket_regex: text(keys::AZDO_TICKET_REGEX),
                date_format,
                type_map,
                default_type: text(keys::AZDO_BRANCH_DEFAULT_TYPE),
                seq_width: int(keys::AZDO_BRANCH_SEQ_WIDTH, 1, 6) as usize,
                slug_max: int(keys::AZDO_BRANCH_TITLE_SLUG_MAX, 8, 120) as usize,
            },
            rank_timeout: secs(keys::AZDO_RANK_TIMEOUT_S, 60.0),
            impl_timeout: secs(keys::AZDO_IMPL_TIMEOUT_S, 60.0),
            repo_path: text(keys::AZDO_REPO_PATH),
            repo_name: text(keys::AZDO_REPO_NAME),
            scope_path: text(keys::AZDO_SCOPE_PATH),
            // Set-but-empty stays empty: that is the documented "off".
            scope_map: parse_scope_map(&s.str(keys::AZDO_SCOPE_MAP)),
            docs_path: text(keys::AZDO_DOCS_PATH),
            base_branch: text(keys::AZDO_BASE_BRANCH),
            backend,
            poll_seconds: int(keys::AZDO_POLL_SECONDS, 60, 86_400) as u64,
            max_cards: int(keys::AZDO_MAX_CARDS_PER_POLL, 1, 20) as usize,
            settle: Duration::from_secs(int(keys::AZDO_SETTLE_SECONDS, 0, 3600) as u64),
            settle_max: Duration::from_secs(int(keys::AZDO_SETTLE_MAX_SECONDS, 60, 7200) as u64),
            auto_states,
            in_progress_state: text(keys::AZDO_IN_PROGRESS_STATE),
            code_review_state: text(keys::AZDO_CODE_REVIEW_STATE),
            deploy_pipeline_id: int(keys::AZDO_DEPLOY_PIPELINE_ID, 0, i64::MAX),
            deploy_stage: text(keys::AZDO_DEPLOY_STAGE),
            deploy_poll_seconds: int(keys::AZDO_DEPLOY_POLL_SECONDS, 10, 86_400) as u64,
            deploy_cancel_after_pass: s.bool(keys::AZDO_DEPLOY_CANCEL_AFTER_PASS),
            // Set-but-empty stays empty: the documented "state only".
            review_fields: parse_fields(&s.str(keys::AZDO_REVIEW_FIELDS)),
            done_state: text(keys::AZDO_DONE_STATE),
            impediment_states: list(keys::AZDO_IMPEDIMENT_STATES),
            max_attempts: int(keys::AZDO_MAX_ATTEMPTS, 1, 10),
            auto_creator: text(keys::AZDO_AUTO_CREATOR),
            assess_details: s.bool(keys::AZDO_ASSESS_DETAILS),
            show_prompt: s.bool(keys::AZDO_SHOW_PROMPT),
            auto_answer: s.bool(keys::AZDO_AUTO_ANSWER),
            sync_wrapper_repos: s.bool(keys::AZDO_SYNC_WRAPPER_REPOS),
            commit_wrapper: s.bool(keys::AZDO_COMMIT_WRAPPER),
            batch_sprint_one_thread: s.bool(keys::AZDO_BATCH_SPRINT_ONE_THREAD),
            commit_subject_format: text(keys::AZDO_COMMIT_SUBJECT_FORMAT),
            commit_fix_rounds: int(keys::AZDO_COMMIT_FIX_ROUNDS, 0, 3),
            conflict_fix_rounds: int(keys::AZDO_CONFLICT_FIX_ROUNDS, 0, 3),
            sync_docs_turn: s.bool(keys::AZDO_SYNC_DOCS_TURN),
            delete_thread_on_done: s.bool(keys::AZDO_DELETE_THREAD_ON_DONE),
            batch_parents: s.bool(keys::AZDO_BATCH_PARENTS),
            work_hours: text(keys::AZDO_WORK_HOURS),
            work_days,
            utc_offset: s
                .get(keys::AZDO_UTC_OFFSET_HOURS)
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .unwrap_or(keys::AZDO_UTC_OFFSET_HOURS.default),
            autostart: s.bool(keys::AZDO_AUTOSTART),
            sync_scopes: list(keys::AZDO_SYNC_SCOPES),
            sync_assignee: Some(s.str(keys::AZDO_SYNC_ASSIGNEE).trim().to_owned())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| text(keys::AZDO_ASSIGNEE)),
            sync_sum_field: text(keys::AZDO_SYNC_SUM_FIELD),
        }
    }
}

/// `"frontend=apps/web;backend=apps/api"` in order, keys lowercased; malformed pairs dropped.
fn parse_scope_map(raw: &str) -> Vec<(String, String)> {
    raw.split(';')
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            let (k, v) = (k.trim(), v.trim());
            (!k.is_empty() && !v.is_empty()).then(|| (k.to_lowercase(), v.to_owned()))
        })
        .collect()
}

/// `"Custom.A=x y;Custom.B=z"` in order, names and values trimmed (case kept); malformed or
/// empty pairs dropped.
fn parse_fields(raw: &str) -> Vec<(String, String)> {
    raw.split(';')
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            let (k, v) = (k.trim(), v.trim());
            (!k.is_empty() && !v.is_empty()).then(|| (k.to_owned(), v.to_owned()))
        })
        .collect()
}

/// The scope paths of one card (docs/designs/work-card-scope-and-already-fixed.md A): every
/// `scope_map` path whose key is a whole tag of the card or a `[key]` in its title, map order,
/// deduped; none matched = `[scope_path]`. Also returns the matched keys (for the log line).
pub fn scope_match(cfg: &Config, item: &WorkItem) -> (Vec<String>, Vec<String>) {
    let tags: Vec<String> = item
        .tags
        .split(';')
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    let title = item.title.to_lowercase();
    let (mut paths, mut keys) = (Vec::new(), Vec::new());
    for (key, path) in &cfg.scope_map {
        if tags.contains(key) || title.contains(&format!("[{key}]")) {
            keys.push(key.clone());
            if !paths.contains(path) {
                paths.push(path.clone());
            }
        }
    }
    if paths.is_empty() {
        paths.push(cfg.scope_path.clone());
    }
    (paths, keys)
}

/// [`scope_match`]'s paths.
pub fn scope_for(cfg: &Config, item: &WorkItem) -> Vec<String> {
    scope_match(cfg, item).0
}

/// The scope of a group run over `items` (its parent and targets): the union of their
/// [`scope_for`] in map order, then `scope_path` when some card matched nothing.
pub fn scope_union(cfg: &Config, items: &[&WorkItem]) -> Vec<String> {
    let all: Vec<String> = items.iter().flat_map(|i| scope_for(cfg, i)).collect();
    let mut order: Vec<&String> = cfg.scope_map.iter().map(|(_, p)| p).collect();
    order.push(&cfg.scope_path);
    let mut out: Vec<String> = Vec::new();
    for p in order {
        if all.contains(p) && !out.contains(p) {
            out.push(p.clone());
        }
    }
    out
}

/// `` `apps/web` `` or `` `apps/web` or `apps/api` `` (prompt and thread lines).
pub fn scope_text(scope: &[String]) -> String {
    scope
        .iter()
        .map(|p| format!("`{p}`"))
        .collect::<Vec<_>>()
        .join(" or ")
}

/// `"0,1,2"` (Monday = 0); an empty or invalid list is Monday..Friday.
fn parse_work_days(raw: &str) -> Vec<u32> {
    let days: Option<Vec<u32>> = raw
        .split(',')
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(|d| d.parse::<u32>().ok().filter(|d| *d <= 6))
        .collect();
    match days {
        Some(days) if !days.is_empty() => days,
        _ => {
            tracing::warn!(
                value = raw,
                reason = "empty or invalid",
                "work: AZDO_WORK_DAYS fallback"
            );
            vec![0, 1, 2, 3, 4]
        }
    }
}

fn parse_window(raw: &str) -> Option<(NaiveTime, NaiveTime)> {
    let (a, b) = raw.split_once('-')?;
    let t = |s: &str| NaiveTime::parse_from_str(s.trim(), "%H:%M").ok(); // silent-ok: caller warns "work: work hours ignored" when None
    Some((t(a)?, t(b)?))
}

/// Uncached stage (timeline) reads per sha per tick, oldest (own) containing build first; a
/// build whose stage or run completed is read once and cached ([`Work::deploy_tick`]).
pub const DEPLOY_STAGE_READS: usize = 5;

/// One build's timeline as the deploy gate keeps it: the stage record (None = no such record).
type StageRead = Option<azdo::StageState>;

/// Who broke a failed deploy ([`deploy_failures`]).
#[derive(Clone, Debug, PartialEq)]
pub enum Culprit {
    /// The sha's own (oldest containing) build failed: this card.
    Own,
    /// Only later builds failed; the `sourceVersion` of the oldest failed one.
    Later(String),
}

/// The deploy gate's call on one sha (docs/daily-work.md deploy gate): no fail, no timeout
/// (owner 2026-12-09); a row waits until a containing build is green or `!work deploy <id>`.
#[derive(Clone, Debug, PartialEq)]
pub enum DeployVerdict {
    Pass { build: i64 },
    Wait,
}

/// One containing build that ended failed ([`deploy_failures`]): reported once, never fails a row.
#[derive(Clone, Debug, PartialEq)]
pub struct DeployFailure {
    pub build: i64,
    /// The stage result (`failed`, ...); `failed` when the build died before the stage.
    pub result: String,
    pub culprit: Culprit,
}

/// The build of the merge commit `merge_sha` itself (`sourceVersion` starts with it, any case;
/// docs/designs/work-deploy-cancel.md). No ancestor check: a later commit's build never matches.
pub fn own_build<'b>(builds: &'b [azdo::Build], merge_sha: &str) -> Option<&'b azdo::Build> {
    let merge = merge_sha.trim().to_ascii_lowercase();
    if merge.is_empty() {
        return None;
    }
    builds
        .iter()
        .find(|b| b.source_version.to_ascii_lowercase().starts_with(&merge))
}

/// The deploy verdict of one sha (pure; docs/daily-work.md deploy gate). `containing` = the
/// pipeline's base-branch builds whose `sourceVersion` contains the sha (own or anyone's),
/// newest first, each with its stage record (None = no such record). Pass = any stage succeeded
/// (a later failure does not undo a deploy); else Wait, however long and whatever failed.
pub fn deploy_verdict(containing: &[(azdo::Build, Option<azdo::StageState>)]) -> DeployVerdict {
    containing
        .iter()
        .find(|(_, s)| s.as_ref().is_some_and(azdo::StageState::succeeded))
        .map_or(DeployVerdict::Wait, |(b, _)| DeployVerdict::Pass {
            build: b.id,
        })
}

/// The containing builds (newest first, as [`deploy_verdict`]) that ended failed, oldest first:
/// stage completed non-green (canceled/skipped are not failures: a newer build will contain the
/// sha), or no stage record and the build completed `failed`. Every entry carries the culprit
/// of the oldest failed build: `Own` when that is the sha's own (oldest containing) build.
pub fn deploy_failures(
    containing: &[(azdo::Build, Option<azdo::StageState>)],
) -> Vec<DeployFailure> {
    let ended_failed = |b: &azdo::Build, s: &Option<azdo::StageState>| match s {
        Some(s) if s.completed() => !matches!(
            s.result.to_ascii_lowercase().as_str(),
            "canceled" | "cancelled" | "skipped"
        ),
        // No stage record: the build failed before reaching it.
        None => {
            b.status.eq_ignore_ascii_case("completed") && b.result.eq_ignore_ascii_case("failed")
        }
        Some(_) => false,
    };
    // Oldest first: the first failed one is the commit that broke the pipeline.
    let failed: Vec<&(azdo::Build, Option<azdo::StageState>)> = containing
        .iter()
        .rev()
        .filter(|(b, s)| ended_failed(b, s))
        .collect();
    let Some((first, _)) = failed.first() else {
        return Vec::new();
    };
    let culprit = if containing.last().is_some_and(|(o, _)| o.id == first.id) {
        Culprit::Own
    } else {
        Culprit::Later(first.source_version.clone())
    };
    failed
        .iter()
        .map(|(b, s)| DeployFailure {
            build: b.id,
            result: s
                .as_ref()
                .map(|s| s.result.clone())
                .filter(|r| !r.is_empty())
                .unwrap_or_else(|| "failed".to_owned()),
            culprit: culprit.clone(),
        })
        .collect()
}

/// Inside `AZDO_WORK_HOURS` on an `AZDO_WORK_DAYS` day. A window that wraps midnight belongs to
/// the day it started on; an unparsable window is always open.
pub fn within_work_hours(cfg: &Config, now: NaiveDateTime) -> bool {
    let Some((start, end)) = parse_window(&cfg.work_hours) else {
        tracing::warn!(value = %cfg.work_hours, reason = "unparsable", "work: work hours ignored");
        return true;
    };
    let t = now.time();
    let weekday = now.weekday().num_days_from_monday();
    let day_ok = |d: u32| cfg.work_days.contains(&d);
    if start <= end {
        return start <= t && t <= end && day_ok(weekday);
    }
    if t >= start {
        day_ok(weekday)
    } else if t <= end {
        day_ok((weekday + 6) % 7)
    } else {
        false
    }
}

// ── Store ─────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub work_item_id: i64,
    pub rev: i64,
    pub title: String,
    pub work_item_type: String,
    pub status: String,
    pub thread_id: Option<u64>,
    pub branch_name: Option<String>,
    pub note: Option<String>,
    /// Short sha of the branch commit, once merged.
    pub sha: Option<String>,
    /// Implementation turns taken after an Impediment.
    pub attempts: i64,
    /// Highest comment id the loop has read.
    pub last_comment_id: i64,
    /// The parent id of the `!work now` approval this row was started by; None = automatic loop.
    pub group_id: Option<i64>,
}

/// A row the deploy gate holds: `deploying`, or a legacy `failed` row with a `deploy:` note.
fn is_deploy_row(r: &Row) -> bool {
    r.status == DEPLOYING
        || (r.status == FAILED && r.note.as_deref().is_some_and(|n| n.starts_with("deploy:")))
}

/// A partial row update: `None` leaves a column alone.
#[derive(Clone, Debug, Default)]
pub struct Patch {
    pub status: Option<String>,
    pub thread_id: Option<u64>,
    pub branch_name: Option<String>,
    pub note: Option<String>,
    pub rev: Option<i64>,
    pub sha: Option<String>,
    pub attempts: Option<i64>,
    pub last_comment_id: Option<i64>,
    pub group_id: Option<i64>,
}

impl Patch {
    fn status(status: &str, note: &str) -> Self {
        Self {
            status: Some(status.into()),
            note: Some(note.into()),
            ..Self::default()
        }
    }
}

/// `!work` state in the bot's SQLite db (tables in [`SCHEMA`] + [`AUTO_SCHEMA`]).
pub struct Store(Db);

fn now_ts() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or_default() // silent-ok: clock before epoch, 0.0 is a sane timestamp
}

const ROW_COLUMNS: &str = "work_item_id, rev, title, work_item_type, status, thread_id, branch_name, note, sha, attempts, last_comment_id, group_id";

const APPROVAL_COLUMNS: &str =
    "id, parent_id, child_ids, channel_id, message_id, status, title, instructions";

fn read_approval(r: &rusqlite::Row<'_>) -> rusqlite::Result<approval::Approval> {
    let ids: String = r.get(2)?;
    Ok(approval::Approval {
        id: r.get(0)?,
        parent_id: r.get(1)?,
        // silent-ok: the column is written only by `insert_approval` as a JSON array
        child_ids: serde_json::from_str(&ids).unwrap_or_default(),
        channel_id: r.get::<_, Option<i64>>(3)?.map(|v| v as u64),
        message_id: r.get::<_, Option<i64>>(4)?.map(|v| v as u64),
        status: r.get(5)?,
        title: r.get(6)?,
        instructions: r.get(7)?,
    })
}

const BATCH_COLUMNS: &str = "id, sprint_path, sprint_name, approval_ids, lines, channel_id, message_id, status, current_approval, stop_reason, selected, child_filter, cards";

fn read_batch(r: &rusqlite::Row<'_>) -> rusqlite::Result<approval::Batch> {
    let ids: String = r.get(3)?;
    Ok(approval::Batch {
        id: r.get(0)?,
        sprint_path: r.get(1)?,
        sprint_name: r.get(2)?,
        // silent-ok: the column is written only by `insert_batch` as a JSON array
        approval_ids: serde_json::from_str(&ids).unwrap_or_default(),
        lines: r.get(4)?,
        channel_id: r.get::<_, Option<i64>>(5)?.map(|v| v as u64),
        message_id: r.get::<_, Option<i64>>(6)?.map(|v| v as u64),
        status: r.get(7)?,
        current_approval: r.get(8)?,
        stop_reason: r.get(9)?,
        // silent-ok: the column is written only by `set_batch_pick` as a JSON array
        selected: r
            .get::<_, Option<String>>(10)?
            .and_then(|s| serde_json::from_str(&s).ok()),
        child_filter: r.get(11)?,
        // silent-ok: the column is written only by `insert_batch`; no cards = no select, only Run all
        cards: r
            .get::<_, Option<String>>(12)?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default(), // silent-ok: see above
    })
}

fn read_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        work_item_id: r.get(0)?,
        rev: r.get(1)?,
        title: r.get(2)?,
        work_item_type: r.get(3)?,
        status: r.get(4)?,
        thread_id: r.get::<_, Option<i64>>(5)?.map(|v| v as u64),
        branch_name: r.get(6)?,
        note: r.get(7)?,
        sha: r.get(8)?,
        attempts: r.get(9)?,
        last_comment_id: r.get(10)?,
        group_id: r.get(11)?,
    })
}

impl Store {
    pub fn new(conn: Connection) -> Self {
        Self(Db::new(conn))
    }

    /// Inserts or refreshes the card; a known row keeps its thread, branch, sha and counters.
    pub fn upsert(&self, item: &WorkItem, status: &str) {
        let now = now_ts();
        let res = self.0.conn().execute(
            "INSERT INTO azdo_work_items (work_item_id, rev, title, work_item_type, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
             ON CONFLICT(work_item_id) DO UPDATE SET rev = excluded.rev, title = excluded.title,
                work_item_type = excluded.work_item_type, status = excluded.status,
                updated_at = excluded.updated_at",
            params![item.id, item.rev, item.title, item.work_item_type, status, now],
        );
        if let Err(e) = res {
            tracing::error!(id = item.id, error = %e, "work: row upsert failed");
        }
    }

    /// Owner 2026-11-20: an approved `!work now` card starts the card over — status `''`, no
    /// thread, branch, note, sha, attempts, comment mark or group — so the same card runs again
    /// while it is not Done. `rev` is left alone here; the caller (`Work::restart_row`) upserts
    /// right after, which stores the card's current rev.
    pub fn restart(&self, id: i64) -> Result<(), String> {
        self.0
            .conn()
            .execute(
                "UPDATE azdo_work_items SET status = '', thread_id = NULL, branch_name = NULL,
                    note = NULL, sha = NULL, attempts = 0, last_comment_id = 0, group_id = NULL,
                    updated_at = ?2
                  WHERE work_item_id = ?1",
                params![id, now_ts()],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Owner 2026-11-20: `!clear` in a card's thread forgets that card, so a later poll sees it
    /// as new and opens a fresh thread (rows are per card, `thread_id` is not unique).
    /// Returns the work item ids it dropped, oldest row first.
    pub fn forget_thread(&self, thread: u64) -> Vec<i64> {
        let conn = self.0.conn();
        let ids: Vec<i64> = match conn.prepare(
            "SELECT work_item_id FROM azdo_work_items WHERE thread_id = ?1 ORDER BY work_item_id",
        ) {
            Ok(mut stmt) => match stmt.query_map(params![thread as i64], |r| r.get(0)) {
                Ok(rows) => rows.filter_map(Result::ok).collect(),
                Err(e) => {
                    tracing::error!(thread, error = %e, "work: thread rows not read; nothing forgotten");
                    return Vec::new();
                }
            },
            Err(e) => {
                tracing::error!(thread, error = %e, "work: thread rows not read; nothing forgotten");
                return Vec::new();
            }
        };
        if ids.is_empty() {
            return ids;
        }
        if let Err(e) = conn.execute(
            "DELETE FROM azdo_work_items WHERE thread_id = ?1",
            params![thread as i64],
        ) {
            tracing::error!(thread, ids = ?ids, error = %e, "work: rows not forgotten");
            return Vec::new();
        }
        ids
    }

    /// Err on an unknown column value (`thread_id` 0) or a db fault.
    pub fn update(&self, id: i64, patch: &Patch) -> Result<(), String> {
        if patch.thread_id == Some(0) {
            return Err(format!("thread_id 0 is not a Discord thread (WI #{id})"));
        }
        let mut sets = vec!["updated_at = ?".to_owned()];
        let mut values: Vec<rusqlite::types::Value> = vec![now_ts().into()];
        let mut set = |col: &str, v: rusqlite::types::Value| {
            sets.push(format!("{col} = ?"));
            values.push(v);
        };
        if let Some(v) = &patch.status {
            set("status", v.clone().into());
        }
        if let Some(v) = patch.thread_id {
            set("thread_id", (v as i64).into());
        }
        if let Some(v) = &patch.branch_name {
            set("branch_name", v.clone().into());
        }
        if let Some(v) = &patch.note {
            set("note", v.clone().into());
        }
        if let Some(v) = patch.rev {
            set("rev", v.into());
        }
        if let Some(v) = &patch.sha {
            set("sha", v.clone().into());
        }
        if let Some(v) = patch.attempts {
            set("attempts", v.into());
        }
        if let Some(v) = patch.last_comment_id {
            set("last_comment_id", v.into());
        }
        if let Some(v) = patch.group_id {
            set("group_id", v.into());
        }
        values.push(id.into());
        let sql = format!(
            "UPDATE azdo_work_items SET {} WHERE work_item_id = ?",
            sets.join(", ")
        );
        self.0
            .conn()
            .execute(&sql, rusqlite::params_from_iter(values))
            .map(drop)
            .map_err(|e| format!("work row update: {e}"))
    }

    pub fn get(&self, id: i64) -> Option<Row> {
        self.0
            .conn()
            .query_row(
                &format!("SELECT {ROW_COLUMNS} FROM azdo_work_items WHERE work_item_id = ?1"),
                [id],
                read_row,
            )
            .optional()
            .unwrap_or_else(|e| {
                tracing::error!(id, error = %e, "work: row read failed");
                None
            })
    }

    fn query(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Vec<Row> {
        let conn = self.0.conn();
        let rows = conn.prepare(sql).and_then(|mut stmt| {
            stmt.query_map(args, read_row)?
                .collect::<rusqlite::Result<Vec<_>>>()
        });
        rows.unwrap_or_else(|e| {
            tracing::error!(error = %e, "work: rows read failed");
            Vec::new()
        })
    }

    /// Newest first.
    pub fn all_rows(&self) -> Vec<Row> {
        self.query(
            &format!("SELECT {ROW_COLUMNS} FROM azdo_work_items ORDER BY updated_at DESC, work_item_id DESC"),
            &[],
        )
    }

    /// Unix time of the row's last write (the deploy gate's clock: a [`DEPLOYING`] row is
    /// written only when it is armed).
    pub fn updated_at(&self, id: i64) -> Option<f64> {
        self.0
            .conn()
            .query_row(
                "SELECT updated_at FROM azdo_work_items WHERE work_item_id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()
            .unwrap_or_else(|e| {
                tracing::error!(id, error = %e, "work: row read failed");
                None
            })
    }

    pub fn rows_with_status(&self, status: &str) -> Vec<Row> {
        self.query(
            &format!(
                "SELECT {ROW_COLUMNS} FROM azdo_work_items WHERE status = ?1 ORDER BY work_item_id"
            ),
            &[&status],
        )
    }

    /// Reserves the next branch counter of `(day, scope)`, starting at 1.
    pub fn next_seq(&self, day: &str, scope: &str) -> i64 {
        self.0
            .conn()
            .query_row(
                "INSERT INTO branch_seq (day, scope, seq) VALUES (?1, ?2, 1)
                 ON CONFLICT(day, scope) DO UPDATE SET seq = seq + 1 RETURNING seq",
                params![day, scope],
                |r| r.get(0),
            )
            .unwrap_or_else(|e| {
                tracing::error!(day, scope, error = %e, "work: branch counter failed");
                1
            })
    }

    /// The counter values used so far; 0 when none.
    pub fn peek_seq(&self, day: &str, scope: &str) -> i64 {
        self.0
            .conn()
            .query_row(
                "SELECT seq FROM branch_seq WHERE day = ?1 AND scope = ?2",
                params![day, scope],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or(0)
    }

    /// The `!work on|off` switch ([`LoopSwitch::WORK`]); `None` = never switched.
    pub fn poll_enabled(&self) -> Option<bool> {
        LoopSwitch::WORK
            .get(&self.0.conn())
            .inspect_err(|e| tracing::warn!(error = %e, next = "AZDO_AUTOSTART", "work: poll switch unreadable"))
            .ok()
            .flatten()
    }

    pub fn set_poll_enabled(&self, on: bool) {
        if let Err(e) = LoopSwitch::WORK.set(&self.0.conn(), on) {
            tracing::error!(on, error = %e, "work: poll switch not saved");
        }
    }

    fn approvals(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Vec<approval::Approval> {
        let conn = self.0.conn();
        let rows = conn.prepare(sql).and_then(|mut stmt| {
            stmt.query_map(args, read_approval)?
                .collect::<rusqlite::Result<Vec<_>>>()
        });
        rows.unwrap_or_else(|e| {
            tracing::error!(error = %e, "work: approval rows read failed");
            Vec::new()
        })
    }

    /// The `open` approval cards of `parent`, oldest first.
    pub fn approval_open(&self, parent: i64) -> Vec<approval::Approval> {
        self.approvals(
            &format!("SELECT {APPROVAL_COLUMNS} FROM azdo_work_approvals WHERE parent_id = ?1 AND status = 'open' ORDER BY id"),
            &[&parent],
        )
    }

    /// Every `open` approval card, oldest first.
    pub fn open_approvals(&self) -> Vec<approval::Approval> {
        self.approvals(
            &format!("SELECT {APPROVAL_COLUMNS} FROM azdo_work_approvals WHERE status = 'open' ORDER BY id"),
            &[],
        )
    }

    /// Every child id shown on an `open` card: the automatic loop leaves them alone (D4).
    pub fn open_approval_children(&self) -> HashSet<i64> {
        self.open_approvals()
            .into_iter()
            .flat_map(|a| a.child_ids)
            .collect()
    }

    /// A new `open` approval row; its id.
    pub fn insert_approval(&self, parent: i64, child_ids: &[i64]) -> Result<i64, String> {
        let ids = serde_json::to_string(child_ids).map_err(|e| e.to_string())?;
        let conn = self.0.conn();
        conn.execute(
            "INSERT INTO azdo_work_approvals (parent_id, child_ids, status, created_at, updated_at)
             VALUES (?1, ?2, 'open', ?3, ?3)",
            params![parent, ids, now_ts()],
        )
        .map_err(|e| e.to_string())?;
        Ok(conn.last_insert_rowid())
    }

    pub fn approval(&self, id: i64) -> Option<approval::Approval> {
        self.approvals(
            &format!("SELECT {APPROVAL_COLUMNS} FROM azdo_work_approvals WHERE id = ?1"),
            &[&id],
        )
        .into_iter()
        .next()
    }

    pub fn set_approval_message(&self, id: i64, channel: u64, message: u64) -> Result<(), String> {
        self.0
            .conn()
            .execute(
                "UPDATE azdo_work_approvals SET channel_id = ?2, message_id = ?3, updated_at = ?4 WHERE id = ?1",
                params![id, channel as i64, message as i64, now_ts()],
            )
            .map(drop)
            .map_err(|e| e.to_string())
    }

    /// `from` -> `to` in one statement; true only for the call that moved it (a double ✅ runs
    /// once).
    pub fn approval_cas(&self, id: i64, from: &str, to: &str) -> bool {
        match self.0.conn().execute(
            "UPDATE azdo_work_approvals SET status = ?3, updated_at = ?4 WHERE id = ?1 AND status = ?2",
            params![id, from, to, now_ts()],
        ) {
            Ok(n) => n == 1,
            Err(e) => {
                tracing::error!(approval = id, from, to, error = %e, next = "click answered already", "work: approval row write failed");
                false
            }
        }
    }

    /// The owner's modal text; None clears a column.
    pub fn set_approval_edit(
        &self,
        id: i64,
        title: Option<&str>,
        instructions: Option<&str>,
    ) -> Result<(), String> {
        self.0
            .conn()
            .execute(
                "UPDATE azdo_work_approvals SET title = ?2, instructions = ?3, updated_at = ?4 WHERE id = ?1",
                params![id, title, instructions, now_ts()],
            )
            .map(drop)
            .map_err(|e| e.to_string())
    }

    /// The newest `approved` approval of `parent`: the owner's edit a later round of that group
    /// (fix round, resumed answer) reuses.
    pub fn approved_for(&self, parent: i64) -> Option<approval::Approval> {
        self.approvals(
            &format!("SELECT {APPROVAL_COLUMNS} FROM azdo_work_approvals WHERE parent_id = ?1 AND status = 'approved' ORDER BY id DESC LIMIT 1"),
            &[&parent],
        )
        .into_iter()
        .next()
    }

    fn batches(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Vec<approval::Batch> {
        let conn = self.0.conn();
        let rows = conn.prepare(sql).and_then(|mut stmt| {
            stmt.query_map(args, read_batch)?
                .collect::<rusqlite::Result<Vec<_>>>()
        });
        rows.unwrap_or_else(|e| {
            tracing::error!(error = %e, "work: batch rows read failed");
            Vec::new()
        })
    }

    /// A new `open` sprint batch; its id.
    pub fn insert_batch(
        &self,
        sprint_path: &str,
        sprint_name: &str,
        approval_ids: &[i64],
        lines: &str,
        cards: &[BatchCard],
    ) -> Result<i64, String> {
        let ids = serde_json::to_string(approval_ids).map_err(|e| e.to_string())?;
        let cards = serde_json::to_string(cards).map_err(|e| e.to_string())?;
        let conn = self.0.conn();
        conn.execute(
            "INSERT INTO azdo_work_batches (sprint_path, sprint_name, approval_ids, lines, cards, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'open', ?6, ?6)",
            params![sprint_path, sprint_name, ids, lines, cards, now_ts()],
        )
        .map_err(|e| e.to_string())?;
        Ok(conn.last_insert_rowid())
    }

    pub fn batch(&self, id: i64) -> Option<approval::Batch> {
        self.batches(
            &format!("SELECT {BATCH_COLUMNS} FROM azdo_work_batches WHERE id = ?1"),
            &[&id],
        )
        .into_iter()
        .next()
    }

    /// The `open` or `stopped` batches of `sprint_path` (a new `!work now` supersedes them).
    pub fn batches_open(&self, sprint_path: &str) -> Vec<approval::Batch> {
        self.batches(
            &format!("SELECT {BATCH_COLUMNS} FROM azdo_work_batches WHERE sprint_path = ?1 AND status IN ('open', 'stopped') ORDER BY id"),
            &[&sprint_path],
        )
    }

    /// The batches in `status`, oldest first.
    pub fn batches_with_status(&self, status: &str) -> Vec<approval::Batch> {
        self.batches(
            &format!("SELECT {BATCH_COLUMNS} FROM azdo_work_batches WHERE status = ?1 ORDER BY id"),
            &[&status],
        )
    }

    pub fn set_batch_message(&self, id: i64, channel: u64, message: u64) -> Result<(), String> {
        self.0
            .conn()
            .execute(
                "UPDATE azdo_work_batches SET channel_id = ?2, message_id = ?3, updated_at = ?4 WHERE id = ?1",
                params![id, channel as i64, message as i64, now_ts()],
            )
            .map(drop)
            .map_err(|e| e.to_string())
    }

    /// `from` -> `to` in one statement; true only for the call that moved it. `reason` is stored
    /// as `stop_reason` (None clears it).
    pub fn batch_cas(&self, id: i64, from: &str, to: &str, reason: Option<&str>) -> bool {
        match self.0.conn().execute(
            // The pick ends with the run (finished / stopped): the next Run all starts from all.
            "UPDATE azdo_work_batches SET status = ?3, stop_reason = ?4, updated_at = ?5,
               selected = CASE WHEN ?3 IN ('done', 'stopped') THEN NULL ELSE selected END,
               child_filter = CASE WHEN ?3 IN ('done', 'stopped') THEN NULL ELSE child_filter END
             WHERE id = ?1 AND status = ?2",
            params![id, from, to, reason, now_ts()],
        ) {
            Ok(n) => n == 1,
            Err(e) => {
                tracing::error!(batch = id, from, to, error = %e, next = "batch left as it was", "work: batch row write failed");
                false
            }
        }
    }

    /// Stores the pick of an `open` summary (None = all approvals / all children).
    pub fn set_batch_pick(
        &self,
        id: i64,
        selected: Option<&[i64]>,
        child_filter: Option<&str>,
    ) -> Result<(), String> {
        let selected = selected
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| e.to_string())?;
        self.0
            .conn()
            .execute(
                "UPDATE azdo_work_batches SET selected = ?2, child_filter = ?3, updated_at = ?4 WHERE id = ?1",
                params![id, selected, child_filter, now_ts()],
            )
            .map(drop)
            .map_err(|e| e.to_string())
    }

    /// `approved` -> `open` with `child_ids` = the children a Bug-only run left (design D2).
    pub fn approval_reopen(&self, id: i64, child_ids: &[i64]) -> bool {
        let ids = match serde_json::to_string(child_ids) {
            Ok(ids) => ids,
            Err(e) => {
                tracing::error!(approval = id, error = %e, next = "approval stays approved", "work: approval row write failed");
                return false;
            }
        };
        match self.0.conn().execute(
            "UPDATE azdo_work_approvals SET status = 'open', child_ids = ?2, updated_at = ?3 WHERE id = ?1 AND status = 'approved'",
            params![id, ids, now_ts()],
        ) {
            Ok(n) => n == 1,
            Err(e) => {
                tracing::error!(approval = id, error = %e, next = "approval stays approved", "work: approval row write failed");
                false
            }
        }
    }

    pub fn set_batch_current(&self, id: i64, approval: i64) -> Result<(), String> {
        self.0
            .conn()
            .execute(
                "UPDATE azdo_work_batches SET current_approval = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, approval, now_ts()],
            )
            .map(drop)
            .map_err(|e| e.to_string())
    }

    /// Every row holding `thread` (W18: a batch thread holds several parents' rows).
    pub fn thread_rows(&self, thread: u64) -> Vec<Row> {
        self.query(
            &format!(
                "SELECT {ROW_COLUMNS} FROM azdo_work_items WHERE thread_id = ?1 ORDER BY work_item_id"
            ),
            &[&(thread as i64)],
        )
    }

    /// The rows an approval of `group_id` (the parent id) started.
    pub fn group_rows(&self, group_id: i64) -> Vec<Row> {
        self.query(
            &format!(
                "SELECT {ROW_COLUMNS} FROM azdo_work_items WHERE group_id = ?1 ORDER BY work_item_id"
            ),
            &[&group_id],
        )
    }
}

/// The card is in a state the auto loop starts work on.
pub fn in_auto_state(cfg: &Config, item: &WorkItem) -> bool {
    cfg.auto_states
        .iter()
        .any(|s| s.eq_ignore_ascii_case(item.state.trim()))
}

/// The card's creator passes `AZDO_AUTO_CREATOR` (an empty setting allows every creator).
pub fn creator_allowed(cfg: &Config, item: &WorkItem) -> bool {
    if cfg.auto_creator.is_empty() {
        return true;
    }
    let creator = if item.created_by_mail.is_empty() {
        &item.created_by
    } else {
        &item.created_by_mail
    };
    creator.eq_ignore_ascii_case(&cfg.auto_creator)
}

/// The card reached `AZDO_DONE_STATE` (a parked card is dropped then).
pub fn state_closed(cfg: &Config, item: &WorkItem) -> bool {
    item.state.trim().eq_ignore_ascii_case(&cfg.done_state)
}

use approval::BatchCard;

/// How one card of a sprint batch ended (docs/designs/work-sprint-batch.md).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchOutcome {
    /// Every row is `codes_review`, `deploying` or `done`: the batch goes on.
    Clean,
    /// A row is `failed`/`stale`: the reason names it and its note.
    Failed(String),
    /// A row waits for a provider key (`waiting_key`): the batch pauses; the value is the provider.
    Key(String),
    /// A row waits for the owner (`waiting_details`/`waiting_answer`).
    Parked(String),
}

/// Judges the rows of one card's children after its `run_approval` returned. Failed wins over
/// parked; any other status (none expected after a run) counts as failed.
pub fn batch_outcome(rows: &[Row]) -> BatchOutcome {
    let failed = rows.iter().find(|r| {
        ![
            CODES_REVIEW,
            DEPLOYING,
            DONE,
            WAITING_DETAILS,
            WAITING_ANSWER,
            WAITING_KEY,
        ]
        .contains(&r.status.as_str())
    });
    if let Some(r) = failed {
        let note = r
            .note
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(&r.status);
        return BatchOutcome::Failed(format!(
            "WI #{} failed: {}",
            r.work_item_id,
            common::text::clip_fit(note, 200)
        ));
    }
    if let Some(r) = rows.iter().find(|r| r.status == WAITING_KEY) {
        return BatchOutcome::Key(r.note.clone().unwrap_or_default()); // silent-ok: a missing note shows an empty provider
    }
    match rows
        .iter()
        .find(|r| r.status == WAITING_DETAILS || r.status == WAITING_ANSWER)
    {
        Some(r) => BatchOutcome::Parked(format!("WI #{} waiting for an answer", r.work_item_id)),
        None => BatchOutcome::Clean,
    }
}

/// Why [`pick`] leaves a card alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// `!work now`: the card is in `AZDO_DONE_STATE`.
    Closed,
    /// The automatic loop: the state is not one of `AZDO_AUTO_STATES`.
    NotAutoState,
    /// The automatic loop: `AZDO_AUTO_CREATOR` did not create it.
    Creator,
}

/// The one rule for "which cards run" (ROADMAP §1 P3, repo UI-state rule): the automatic loop
/// takes a card in `AZDO_AUTO_STATES` that `AZDO_AUTO_CREATOR` created; `!work now` (`forced`)
/// lists any card not in `AZDO_DONE_STATE`, whoever wrote it, on an approval card (owner
/// 2026-11-29). `auto_groups` and `approval::approval_groups` apply it; [`pick_rule_text`] is what
/// `!work help` and `!work status` print.
pub fn pick(cfg: &Config, item: &WorkItem, forced: bool) -> Result<(), Skip> {
    if forced {
        return match state_closed(cfg, item) {
            true => Err(Skip::Closed),
            false => Ok(()),
        };
    }
    if !in_auto_state(cfg, item) {
        return Err(Skip::NotAutoState);
    }
    match creator_allowed(cfg, item) {
        true => Ok(()),
        false => Err(Skip::Creator),
    }
}

/// [`pick`] in words, from the same config: the only text that says which cards run.
pub fn pick_rule_text(cfg: &Config) -> String {
    let creator = if cfg.auto_creator.is_empty() {
        t!(th: "(ทุกคน)", en: "(anyone)")
    } else {
        &cfg.auto_creator
    };
    t!(
        th: format!(
            "รอบอัตโนมัติเริ่มการ์ดเมื่อ state ∈ {:?} และผู้สร้าง = `{creator}`; `!work now` ส่งการ์ดขออนุมัติ 1 ใบต่อ parent ของทุกการ์ดที่ assign ให้คุณและยังไม่ `{}` (ไม่สนเวลาทำงานและผู้สร้าง) — คุณกด ✅ ก่อนจึงเริ่ม และ state/link เขียนลง child ไม่แตะ parent",
            cfg.auto_states, cfg.done_state
        ),
        en: format!(
            "the automatic loop starts a card in state ∈ {:?} created by `{creator}`; `!work now` posts one approval card per parent for every card assigned to you that is not `{}` (ignores work hours and the creator) — nothing starts until you press ✅, and state/link writes go to the children, never the parent",
            cfg.auto_states, cfg.done_state
        )
    )
}

/// No row yet, or a retryable row whose AzDO `rev` moved.
pub fn needs_auto(store: &Store, item: &WorkItem) -> bool {
    match store.get(item.id) {
        None => true,
        Some(row) => RETRYABLE.contains(&row.status.as_str()) && row.rev != item.rev,
    }
}

/// The card the loop works and writes to (owner 2026-11-20): the oldest child that is not
/// `done_state` when `card` has children, else `card` itself. `None` = every child is closed, so
/// there is nothing left to do under this parent.
pub fn work_target(card: &WorkItem, children: &[WorkItem], done_state: &str) -> Option<WorkItem> {
    if children.is_empty() {
        return Some(card.clone());
    }
    children
        .iter()
        .filter(|c| !c.state.trim().eq_ignore_ascii_case(done_state))
        .min_by_key(|c| c.id)
        .cloned()
}

/// Every group's children by parent id (my cards, their siblings, and the children of my own
/// cards), in group order.
pub fn group_children(groups: &[WorkPlanGroup]) -> HashMap<i64, Vec<WorkItem>> {
    let mut out: HashMap<i64, Vec<WorkItem>> = HashMap::new();
    let mut add = |pid: i64, item: &WorkItem| {
        let list = out.entry(pid).or_default();
        if !list.iter().any(|c| c.id == item.id) {
            list.push(item.clone());
        }
    };
    for group in groups {
        if let Some(parent) = group.parent.as_ref() {
            for item in group.mine.iter().chain(group.siblings.iter()) {
                add(parent.id, item);
            }
        }
        for child in &group.children {
            if let Some(pid) = child.parent_id {
                add(pid, child);
            }
        }
    }
    out
}

/// Highest comment id in `comments` (0 when there is none).
pub fn newest_comment_id(comments: &[Comment]) -> i64 {
    comments.iter().map(|c| c.id).max().unwrap_or_default() // silent-ok: no comments means 0, nothing to log
}

/// True when the card, its parent or either comment list carries any text at all.
pub fn has_details(
    item: &WorkItem,
    parent: Option<&WorkItem>,
    comments: &[Comment],
    parent_comments: &[Comment],
) -> bool {
    let written = |w: &WorkItem| {
        [
            &w.description,
            &w.repro_steps,
            &w.system_info,
            &w.acceptance_criteria,
        ]
        .iter()
        .any(|text| !text.trim().is_empty())
    };
    written(item)
        || parent.is_some_and(written)
        || comments.iter().any(|c| !c.text.trim().is_empty())
        || parent_comments.iter().any(|c| !c.text.trim().is_empty())
}

/// The batch reordered by the rank reply: one `WI-<id>` per line, an exact permutation, else None.
pub fn parse_rank_order(reply: &str, batch: &[WorkItem]) -> Option<Vec<WorkItem>> {
    static WI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)WI[-\s]?(\d+)").unwrap());
    let ids: Vec<i64> = reply
        .lines()
        .filter_map(|line| WI.captures(line)?.get(1)?.as_str().parse().ok()) // silent-ok: non-matching lines are normal; permutation check below rejects bad replies
        .collect();
    let unique: HashSet<i64> = ids.iter().copied().collect();
    let wanted: HashSet<i64> = batch.iter().map(|c| c.id).collect();
    if ids.len() != batch.len() || unique != wanted {
        return None;
    }
    Some(
        ids.iter()
            .filter_map(|id| batch.iter().find(|c| c.id == *id).cloned())
            .collect(),
    )
}

// ── Host ──────────────────────────────────────────────────────────

/// What `!work` needs from the bot: blocking backend turns and session bookkeeping.
pub trait WorkHost: Send + Sync {
    /// One backend turn in `channel`'s session; the reply text (error replies start with ❌/⚠️/⏱️).
    fn run(&self, backend: &str, prompt: &str, channel: u64, job: &str) -> String;
    /// Starts `prompt` as a normal job in `channel`: the live ⏳ progress card, its phases and its
    /// usage bar, exactly like a message the owner sends (owner 2026-11-20). Its id and a receiver
    /// of `(is_error, result)`; `None` = no job runner, so `run` is used.
    fn start_job(
        &self,
        _channel: u64,
        _prompt: &str,
    ) -> Option<(String, tokio::sync::oneshot::Receiver<(bool, String)>)> {
        // silent-ok: default for test hosts; the caller falls back to `run`
        None
    }
    fn prepare_session(&self, channel: u64) -> Result<PathBuf, String>;
    /// ROADMAP3 M2: the backend's pre-open ping before a card thread opens (the `My Computer`
    /// flow, `JobControl::ping_new_thread`); an error result = no thread. Default: no ping.
    fn ping_new_thread(&self, backend: &str, channel: u64) -> String {
        // silent-ok: default no-op for test hosts; no error exists
        let _ = (backend, channel);
        String::new()
    }
    /// Pins the thread's backend and its turn cwd (the workspace: `Work::workspace_path`).
    fn bind_thread(&self, thread: u64, backend: &str, repo: &str);
    /// Workspace-switch D1: the thread's `thread_settings` row with the P8 default (no card).
    /// Default: nothing (test hosts).
    fn ensure_settings_row(
        &self,
        thread: u64,
    ) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        // silent-ok: default no-op for test hosts discards its argument; no error exists
        let _ = thread;
        Box::pin(async {})
    }
    fn kill_job(&self, job: &str);
}

// ── Work ──────────────────────────────────────────────────────────

struct Watch {
    ids: Vec<i64>,
    changed_at: f64,
    first_seen: f64,
}

/// One card a run writes to: its state, commit link and row (W2: every not-Done child of an
/// approved group; the card itself for the automatic loop).
#[derive(Clone, Debug)]
struct Target {
    item: WorkItem,
    /// What the prompt carries for it: every comment, or only the fresh ones in a fix round.
    comments: Vec<Comment>,
    /// Implementation turns taken after an Impediment, this run included.
    attempts: i64,
}

/// The owner's side of an approved `!work now` group (D2): the approval row and its edit.
#[derive(Clone, Debug, Default)]
struct GroupEdit {
    approval: i64,
    title: Option<String>,
    instructions: Option<String>,
}

/// An approved card read and restarted by [`Work::approval_run`], ready to become a [`Run`].
struct Prepared {
    parent: WorkItem,
    comments: Vec<Comment>,
    targets: Vec<Target>,
    edit: GroupEdit,
    synced: Option<Vec<git::SyncReport>>,
    /// A Bug-only run: the open non-Bug children left on the card (empty otherwise).
    rest: Vec<i64>,
}

/// Why [`Work::approval_run`] has nothing to run (the card is repainted already).
enum ApprovalSkip {
    /// AzDO unreadable (the text): the card is `open` again.
    Reopened(String),
    /// Every child is Done: the card is `empty`.
    Empty,
    /// A Bug-only run and the card has no open Bug child: the card is `open` again.
    NoBug,
}

/// How [`Work::run_approval`] ended.
enum Ran {
    /// Nothing ran: read failed (card `open`) or every child Done (`empty`).
    Skipped,
    /// Bug-only and no open Bug child: the card stayed `open`.
    NoBug,
    /// Ran; the children a Bug-only run left on the card.
    Done(Vec<i64>),
}

/// What [`Work::run`] works on. One card: `head` = the card, `parent` its parent, one target.
/// A group (`group` set): `head` = the parent P, `parent` None, `parent_comments` = P's.
struct Run<'a> {
    head: &'a WorkItem,
    parent: Option<&'a WorkItem>,
    parent_comments: &'a [Comment],
    targets: Vec<Target>,
    owner_answer: Option<String>,
    group: Option<GroupEdit>,
    /// G4 step 1: the sync an approved group already ran before its rows were restarted.
    synced: Option<Vec<git::SyncReport>>,
}

/// The cards a run's commit and merge mention and link (docs/designs/work-parent-link.md): the
/// parent first when present, then the targets, deduplicated, in order.
pub fn mention_ids(parent: Option<i64>, targets: &[i64]) -> Vec<i64> {
    let mut ids: Vec<i64> = Vec::new();
    for id in parent.into_iter().chain(targets.iter().copied()) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// Files a `git diff` output touches (its `diff --git` headers).
fn diff_files(full: &str) -> usize {
    full.lines()
        .filter(|l| l.starts_with("diff --git "))
        .count()
}

/// `#1 #2`: the Azure Repos work item mention line of `ids`.
pub fn mention_line(ids: &[i64]) -> String {
    ids.iter()
        .map(|c| format!("#{c}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// What [`Work::implement`] left for one run (one parent of a W18 batch).
enum Step {
    /// Committed locally on the run's branch: short `sha`, the diff `stat` and `full` text.
    Committed {
        sha: String,
        stat: String,
        full: String,
    },
    /// No commit: every row is failed, parked or already sent on; nothing of it is committed.
    Dropped,
}

impl Run<'_> {
    fn ids(&self) -> Vec<i64> {
        self.targets.iter().map(|t| t.item.id).collect()
    }

    /// The highest Impediment round of the targets (0 = first run).
    fn round(&self) -> i64 {
        self.targets.iter().map(|t| t.attempts).max().unwrap_or(0)
    }

    /// D2: the owner's edited title names the commit and the branch slug of a group; else the
    /// head's title.
    fn title(&self) -> String {
        self.group
            .as_ref()
            .and_then(|g| g.title.clone())
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| self.head.title.clone())
    }

    /// [`mention_ids`] of this run: a group's head is the parent P, one card's is `parent`.
    fn mention_ids(&self) -> Vec<i64> {
        let parent = if self.group.is_some() {
            Some(self.head.id)
        } else {
            self.parent.map(|p| p.id)
        };
        let targets: Vec<i64> = self.targets.iter().map(|t| t.item.id).collect();
        mention_ids(parent, &targets)
    }
}

/// Monotonic seconds since the first call (the settle clock).
pub fn mono_now() -> f64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_secs_f64()
}

/// Boot loop: waits for the wired [`Work`], recovers interrupted rows, then polls every
/// `AZDO_POLL_SECONDS` while the switch is on.
pub async fn run_loop(slot: Arc<std::sync::OnceLock<Arc<Work>>>) {
    let work = loop {
        if let Some(work) = slot.get() {
            break work.clone();
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    work.recover().await;
    if !work.cfg.azdo.configured() {
        tracing::info!(reason = "not configured", "work: poll loop off");
        return;
    }
    let deployer = work.clone();
    tokio::spawn(async move { deployer.deploy_loop().await });
    let every = Duration::from_secs(work.cfg.poll_seconds);
    tracing::info!(secs = every.as_secs(), "work: poll loop start");
    loop {
        if work.poll_enabled() {
            let summary = work.poll_at(false, mono_now(), work.local_now()).await;
            tracing::info!(summary = %summary, "work: scheduled poll");
            work.resume_paused().await;
        }
        tokio::time::sleep(every).await;
    }
}

pub struct Work {
    cfg: Config,
    store: Arc<Store>,
    host: Arc<dyn WorkHost>,
    azdo: Azdo,
    queue: EditQueue,
    main: Option<u64>,
    poll_on: AtomicBool,
    /// One poll at a time; every `run_card` (watchers and `auto_groups`) runs inside it, so it
    /// is also the one-card-at-a-time lock on the clone (ROADMAP §1 P3: the old `impl_lock`
    /// was always taken under this one and never blocked anything).
    poll_lock: tokio::sync::Mutex<()>,
    auth_reported: AtomicBool,
    watches: Mutex<HashMap<i64, Watch>>,
    background: Mutex<Vec<JoinHandle<()>>>,
    /// `!work sync` and the web view of `/work` ([`Work::attach_board`]); unset = not wired.
    board: std::sync::OnceLock<(Arc<board_sync::BoardSync>, u16)>,
    /// Approval id -> parent title, for the ✏️ modal's prefill (a modal must answer within 3 s).
    /// ponytail: in memory only; after a restart the modal reads the title from AzDO.
    approval_titles: Mutex<HashMap<i64, String>>,
    /// Deploy gate: commit sha -> the last `build/stage` state logged, so `work: deploy wait`
    /// logs once per change, not every poll. In memory only (a restart logs once more).
    deploy_seen: Mutex<HashMap<String, String>>,
    /// Deploy gate: build id -> (the build's listed `status/result`, its stage record) once final
    /// (stage or build completed), so later ticks skip the read. Used only while the listed
    /// `status/result` is unchanged: a re-run keeps the build id but flips its status. Entries
    /// leave with the build from the builds list. In memory only.
    deploy_stages: Mutex<HashMap<i64, (String, StageRead)>>,
    /// Deploy gate: `(sha, build id)` of a failed containing build already reported in the
    /// thread, so each failure posts once, not every tick. In memory (a restart posts once more).
    deploy_failed_seen: Mutex<HashSet<(String, i64)>>,
    /// Deploy gate: builds whose timeline lacked the configured stage, already warned once.
    deploy_unfound: Mutex<HashSet<i64>>,
    /// Deploy gate: build ids a cancel was sent for (ok or not), so each is tried once per
    /// process (docs/designs/work-deploy-cancel.md).
    deploy_cancelled: Mutex<HashSet<i64>>,
    /// Build ids `!work deploy` / `last` queued ([`Work::redeploy_latest`]): never cancelled by
    /// `deploy_cancel_after_pass`, even when their sha is a card's merge sha. In memory.
    deploy_queued: Mutex<HashSet<i64>>,
    /// One deploy check at a time ([`Work::deploy_tick`]); never `poll_lock`, so a long card or
    /// batch never starves the watcher (docs/designs/work-deploy-decouple.md D1).
    deploy_lock: tokio::sync::Mutex<()>,
    /// `(repository id, project id)` of `AZDO_REPO_NAME`, read once on the first merge link
    /// (docs/designs/work-parent-link.md B); a failed read is not cached.
    repo_ids: tokio::sync::OnceCell<(String, String)>,
}

/// Least spacing of the progress card's repaints (a step change repaints at once).
/// ponytail: constant, not `LIVE_CLI_PROGRESS_INTERVAL_S` (that setting is not on `Work`); wire it
/// if the owner wants a different tick.
const SYNC_CARD_TICK: Duration = Duration::from_secs(5);

/// G2 of docs/designs/work-sync-progress.md: one embed card per sync in the main channel, edited
/// as the sync publishes steps and every [`SYNC_CARD_TICK`], then to its final state. Reads the
/// latest watch value only, so it never slows the sync; Discord failures never reach it.
async fn progress_card_driver(
    queue: EditQueue,
    main: Option<u64>,
    mut rx: tokio::sync::watch::Receiver<Option<board_sync::SyncProgress>>,
    port: u16,
) {
    let url = format!("http://127.0.0.1:{port}/work");
    let render = |p: &board_sync::SyncProgress| board_sync::progress_embed(p, Instant::now(), &url);
    let mut handled: Option<Instant> = None;
    loop {
        if rx.changed().await.is_err() {
            return;
        }
        let Some(mut p) = rx.borrow_and_update().clone() else {
            continue;
        };
        if handled == Some(p.started) {
            continue;
        }
        handled = Some(p.started);
        let Some(channel) = main.and_then(Id::<ChannelMarker>::new_checked) else {
            tracing::warn!(target: "bot::work", run_id = p.run_id, next = "sync continues without the card", "work-board: no main channel, progress card skipped");
            continue;
        };
        let card = Message {
            embeds: vec![render(&p)],
            ..Message::default()
        };
        let message = match queue.out().send(channel, &card).await {
            Ok(id) => id,
            Err(e) => {
                tracing::warn!(target: "bot::work", run_id = p.run_id, channel = channel.get(), error = %e, next = "sync continues without the card", "work-board: progress card post failed");
                continue;
            }
        };
        tracing::info!(target: "bot::work", run_id = p.run_id, channel = channel.get(), message_id = message.get(), "work-board: progress card posted");
        let target = MessageRef { channel, message };
        while p.outcome.is_none() {
            tokio::select! {
                changed = rx.changed() => if changed.is_err() { return },
                () = tokio::time::sleep(SYNC_CARD_TICK) => {}
            }
            if let Some(latest) = rx.borrow_and_update().clone() {
                p = latest;
            }
            if p.outcome.is_none() {
                queue.queue_edit(target, edit_of(render(&p)));
            }
        }
        queue.flush_edit(target, edit_of(render(&p))).await;
        queue.close(message);
        let outcome = format!("{:?}", p.outcome);
        tracing::info!(target: "bot::work", run_id = p.run_id, outcome = %outcome, ms = p.ended.map_or(0, |e| e.saturating_duration_since(p.started).as_millis() as u64), "work-board: progress card final");
    }
}

fn edit_of(embed: twilight_model::channel::message::Embed) -> Edit {
    Edit {
        embeds: Some(vec![embed]),
        ..Edit::default()
    }
}

/// `3m ago` style age of a unix timestamp.
fn ago(then: i64, now: i64) -> String {
    let secs = (now - then).max(0);
    match secs {
        0..60 => t!(th: format!("{secs} วินาทีที่แล้ว"), en: format!("{secs}s ago")),
        60..3600 => t!(th: format!("{} นาทีที่แล้ว", secs / 60), en: format!("{}m ago", secs / 60)),
        3600..86400 => {
            t!(th: format!("{} ชม.ที่แล้ว", secs / 3600), en: format!("{}h ago", secs / 3600))
        }
        _ => t!(th: format!("{} วันที่แล้ว", secs / 86400), en: format!("{}d ago", secs / 86400)),
    }
}

fn icon(status: &str) -> &'static str {
    match status {
        IMPLEMENTING => "🔧",
        CODES_REVIEW => "🔍",
        DEPLOYING => "🚀",
        WAITING_DETAILS => "⏳",
        WAITING_ANSWER => "🙋",
        WAITING_KEY => "🔑",
        DONE => "✅",
        FAILED => "❌",
        STALE => "💤",
        // `Store::restart` clears the status: a forced run picked the card, its turn not done yet.
        "" => "🆕",
        _ => "•",
    }
}

fn rank_channel(batch: &[WorkItem]) -> u64 {
    let mut ids: Vec<i64> = batch.iter().map(|c| c.id).collect();
    ids.sort_unstable();
    let key = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    RANK_CHANNEL_BASE + (hash & 0xffff_ffff_ffff) * 16
}

/// `AZDO_WORK_DAYS` (Monday = 0) as short day names in the UI language.
fn work_days_text(days: &[u32]) -> String {
    let names: [&str; 7] = t!(
        th: ["จ.", "อ.", "พ.", "พฤ.", "ศ.", "ส.", "อา."],
        en: ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
    );
    days.iter()
        .filter_map(|d| names.get(*d as usize).copied())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `!work` / `!work help`: the commands, how the automatic loop runs (live config values) and the
/// pick rule.
fn help(cfg: &Config) -> String {
    let (poll, hours, utc) = (cfg.poll_seconds, &cfg.work_hours, cfg.utc_offset);
    let (max, settle) = (cfg.max_cards, cfg.settle.as_secs());
    let (deploy_every, stage) = (cfg.deploy_poll_seconds, &cfg.deploy_stage);
    let days = work_days_text(&cfg.work_days);
    let batch = if cfg.batch_parents {
        t!(
            th: "; parent ทุกใบของรอบเดียวกันใช้ thread เดียวและ merge ครั้งเดียว",
            en: "; one round's parents share one thread and one merge"
        )
    } else {
        ""
    };
    let lines = t!(
        th: format!(
            "**`!work`** — งาน Azure DevOps ประจำวัน (ทำงานเองทั้งวงจร)\n- `!work` / `!work help` — คำสั่งทั้งหมด (ข้อความนี้)\n- `!work status` — สถานะการ์ดทั้งหมด\n- `!work now` — ส่งการ์ดขออนุมัติ 1 ใบต่อ parent เดี๋ยวนี้ (ข้ามเวลาทำงาน)\n- `!work on` / `!work off` — เปิด/ปิดรอบอัตโนมัติ (จำค่าไว้ข้าม restart) ขณะเปิด ทุก {poll}s ช่วง {hours} วัน {days} (UTC{utc:+}) รอบหนึ่ง: ตรวจการ์ด Code Review ว่าได้ Impediment ไหม, ทำการ์ดที่ค้างต่อ, แล้วเริ่มงานใหม่ตามกฎด้านล่างไม่เกิน {max} parent (child ที่เข้ากฎของ parent เดียวกันทำใน run เดียว; รอให้นิ่ง {settle}s ก่อน){batch}\n  นอกเวลานั้นข้ามทั้งรอบ; การตรวจ deploy gate ทำทุก {deploy_every}s ทุกเวลา ไม่ว่าจะเปิดหรือปิด\n- `!work sync` — ดึง Sprint Taskboard จาก Azure Boards มาที่หน้า `/work`\n- `!work deploy <id>` — ตรวจ deploy gate ของการ์ดนั้นเดี๋ยวนี้: การ์ดนั้นและการ์ดของ commit เดียวกันกลับไปรอ (`deploying`) แล้วตรวจ CI 1 รอบทันที; การ์ดไป Code Review เมื่อ build ที่มี commit นี้ผ่าน stage `{stage}` เท่านั้น — คำสั่งนี้ไม่บังคับให้ผ่าน (build พังไม่ทำให้การ์ด fail)\n- `!work deploy` / `!work deploy last` — สั่ง pipeline รันใหม่บน commit ล่าสุดของ base branch (ของใครก็ได้; แม้ผ่านแล้วก็ได้ เช่น เพื่อ restart service)"
        ),
        en: format!(
            "**`!work`** — daily Azure DevOps work (fully automatic)\n- `!work` / `!work help` — all commands (this text)\n- `!work status` — all cards' status\n- `!work now` — post one card per parent for you to confirm (ignores work hours)\n- `!work on` / `!work off` — turn the automatic loop on/off (saved across restarts). While on, every {poll}s during {hours} on {days} (UTC{utc:+}) one round checks Code Review cards for Impediment, resumes parked cards, then starts up to {max} parent(s) per the rule below (each parent's matching children in one run; they first wait {settle}s to settle){batch}\n  Outside those hours the whole round is skipped; the deploy gate check runs every {deploy_every}s at any hour, on or off\n- `!work sync` — pull the Azure Boards Sprint Taskboards into the `/work` page\n- `!work deploy <id>` — check that card's deploy gate now: it and every card of the same commit go back to waiting (`deploying`) and one CI check runs at once; a card moves to Code Review only when a build containing its commit has stage `{stage}` green — the command never forces a pass (a failed build never fails a card)\n- `!work deploy` / `!work deploy last` — queue a new pipeline run of the newest base-branch commit (anyone's; also when already green, e.g. to restart the service)"
        )
    );
    format!("{lines}\n{}", pick_rule_text(cfg))
}

impl Work {
    pub fn new(
        cfg: Config,
        store: Arc<Store>,
        host: Arc<dyn WorkHost>,
        queue: EditQueue,
        main: Option<u64>,
    ) -> Arc<Self> {
        let poll_on = store.poll_enabled().unwrap_or(cfg.autostart);
        Arc::new(Self {
            azdo: Azdo::new(cfg.azdo.clone()),
            cfg,
            store,
            host,
            queue,
            main: main.filter(|m| *m != 0),
            poll_on: AtomicBool::new(poll_on),
            poll_lock: tokio::sync::Mutex::new(()),
            auth_reported: AtomicBool::new(false),
            watches: Mutex::new(HashMap::new()),
            background: Mutex::new(Vec::new()),
            board: std::sync::OnceLock::new(),
            approval_titles: Mutex::new(HashMap::new()),
            deploy_seen: Mutex::new(HashMap::new()),
            deploy_stages: Mutex::new(HashMap::new()),
            deploy_failed_seen: Mutex::new(HashSet::new()),
            deploy_unfound: Mutex::new(HashSet::new()),
            deploy_cancelled: Mutex::new(HashSet::new()),
            deploy_queued: Mutex::new(HashSet::new()),
            deploy_lock: tokio::sync::Mutex::new(()),
            repo_ids: tokio::sync::OnceCell::new(),
        })
    }

    /// Wires `!work sync` and the status card's Taskboard line (`port` = the web port that
    /// serves `/work`). A second call is ignored.
    pub fn attach_board(&self, sync: Arc<board_sync::BoardSync>, port: u16) {
        let rx = sync.subscribe();
        if self.board.set((sync, port)).is_err() {
            tracing::warn!(
                port,
                reason = "already attached",
                "work-board: attach ignored"
            );
            return;
        }
        // Not through `spawn`: the driver waits for the next sync forever, `join_background`
        // would never return. It ends when the `BoardSync` (the watch sender) drops.
        match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                rt.spawn(progress_card_driver(
                    self.queue.clone(),
                    self.main,
                    rx,
                    port,
                ));
            }
            Err(e) => tracing::warn!(
                error = %e,
                next = "no progress card",
                "work-board: progress card driver not started"
            ),
        }
    }

    /// The status card's `🗂️ Taskboard` line; `None` when the board is not wired.
    fn taskboard_line(&self) -> Option<String> {
        let (sync, port) = self.board.get()?;
        let synced = match sync.store().last_synced() {
            Some(at) => ago(at, board::unix_now()),
            None => t!(th: "ยังไม่เคย sync", en: "never synced").to_owned(),
        };
        Some(t!(
            th: format!("🗂️ Taskboard: http://127.0.0.1:{port}/work · sync ล่าสุด {synced}"),
            en: format!("🗂️ Taskboard: http://127.0.0.1:{port}/work · synced {synced}")
        ))
    }

    /// `!work sync`: one board sync, then its summary line.
    async fn sync_board(&self) -> String {
        let Some((sync, port)) = self.board.get() else {
            tracing::warn!(reason = "board not wired", "work-board: sync refused");
            return t!(th: "❌ sync ไม่สำเร็จ: ยังไม่ได้ต่อ Taskboard", en: "❌ sync failed: the Taskboard is not wired").to_owned();
        };
        let url = format!("http://127.0.0.1:{port}/work");
        match sync.run().await {
            Ok(r) => {
                let secs = r.ms as f64 / 1000.0;
                let mut text = t!(
                    th: format!(
                        "✅ sync เสร็จ — {} team · {} sprint · {} การ์ด (แม่ {}) · {} คอมเมนต์ · {secs:.1} s · {url}",
                        r.scopes, r.sprints, r.items, r.parents, r.comments
                    ),
                    en: format!(
                        "✅ sync done — {} team · {} sprint · {} cards ({} parents) · {} comments · {secs:.1} s · {url}",
                        r.scopes, r.sprints, r.items, r.parents, r.comments
                    )
                );
                for (scope, error) in &r.failed {
                    text.push_str(&t!(
                        th: format!("\n⚠️ `{scope}` ไม่สำเร็จ: {error}"),
                        en: format!("\n⚠️ `{scope}` failed: {error}")
                    ));
                }
                text
            }
            Err(AzdoError::Auth(e)) => format!("🔑 Azure DevOps: {e}"),
            Err(e) => t!(th: format!("❌ sync ไม่สำเร็จ: {e}"), en: format!("❌ sync failed: {e}")),
        }
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    pub fn poll_enabled(&self) -> bool {
        self.poll_on.load(Ordering::SeqCst)
    }

    /// `!clear` in a card's thread (owner 2026-11-20): forget that card, so the next poll reads it
    /// as new and opens a fresh thread. Returns the work item ids dropped, oldest first.
    pub fn reset_thread(&self, thread: u64) -> Vec<i64> {
        let ids = self.store.forget_thread(thread);
        tracing::info!(thread, ids = ?ids, "work: thread cleared, card forgotten");
        ids
    }

    fn set_poll(&self, on: bool) {
        self.store.set_poll_enabled(on);
        self.poll_on.store(on, Ordering::SeqCst);
        tracing::info!(on, "work: poll switched");
    }

    /// Wall clock shifted by `AZDO_UTC_OFFSET_HOURS`.
    pub fn local_now(&self) -> NaiveDateTime {
        chrono::Utc::now().naive_utc()
            + chrono::Duration::seconds((self.cfg.utc_offset * 3600.0) as i64)
    }

    fn spawn(&self, fut: impl Future<Output = ()> + Send + 'static) {
        let handle = tokio::spawn(fut);
        let mut bg = self
            .background
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        bg.retain(|h| !h.is_finished());
        bg.push(handle);
    }

    /// Awaits every background task, including ones they spawn.
    pub async fn join_background(&self) {
        loop {
            let handles: Vec<JoinHandle<()>> = std::mem::take(
                &mut *self
                    .background
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            );
            if handles.is_empty() {
                return;
            }
            for h in handles {
                if let Err(e) = h.await {
                    tracing::warn!(error = %e, reason = "background task join failed", "work: background task failed");
                }
            }
        }
    }

    /// Sends `text` split at the Discord limit; the last message id.
    async fn say(&self, channel: u64, text: &str) -> Option<u64> {
        let mut last = None;
        for chunk in chunk_text(text, DISCORD_CHUNK_SIZE) {
            last = self
                .send(
                    channel,
                    &Message {
                        content: chunk,
                        ..Message::default()
                    },
                )
                .await;
        }
        last
    }

    async fn send(&self, channel: u64, msg: &Message) -> Option<u64> {
        let target = Id::<ChannelMarker>::new_checked(channel)?;
        match self.queue.out().send(target, msg).await {
            Ok(id) => Some(id.get()),
            Err(e) => {
                tracing::warn!(channel, error = %e, "work: send failed");
                None
            }
        }
    }

    fn patch(&self, id: i64, patch: &Patch) {
        if let Err(e) = self.store.update(id, patch) {
            tracing::error!(id, error = %e, "work: row update refused");
        }
    }

    fn fail(&self, id: i64, note: &str) {
        tracing::warn!(id, note, "work: card failed");
        self.patch(id, &Patch::status(FAILED, note));
    }

    /// ROADMAP3 M1: one fix turn after the target repo's hook rejected `command`. True when the
    /// caller should retry the command; false once `AZDO_COMMIT_FIX_ROUNDS` is spent or the fix
    /// turn itself failed. `round` counts the turns taken.
    async fn hook_fix_round(
        &self,
        id: i64,
        thread: u64,
        repo: &str,
        command: &str,
        output: &str,
        round: &mut i64,
    ) -> bool {
        let max = self.cfg.commit_fix_rounds;
        tracing::warn!(
            id, command, round = *round, max,
            output = %common::text::clip_chars(output, 300),
            "work: hook rejected commit"
        );
        if *round >= max {
            return false;
        }
        *round += 1;
        tracing::info!(id, command, round = *round, max, "work: hook fix round");
        self.say(
            thread,
            &t!(
                th: format!("🔁 hook ปฏิเสธ `{command}` — ให้ LLM แก้ (รอบ {round}/{max})"),
                en: format!("🔁 The repo's hook rejected `{command}` — asking the model to fix it (round {round}/{max})")
            ),
        )
        .await;
        let reply = self
            .turn_posted(
                prompt::hook_fix_prompt(repo, command, output),
                thread,
                self.cfg.impl_timeout,
            )
            .await;
        match reply {
            Some((r, posted)) if !crate::kill_job::is_error_result(&r) => {
                if !posted {
                    self.say(thread, r.trim()).await;
                }
                true
            }
            _ => {
                tracing::warn!(id, command, round = *round, "work: hook fix turn failed");
                false
            }
        }
    }

    /// D2: up to `AZDO_CONFLICT_FIX_ROUNDS` fix turns on a stopped rebase; git judges the result
    /// (no unmerged files, no markers, `rebase --continue` passes the repo's hooks). Ok = the
    /// rebase finished; Err = the reason (the caller aborts the rebase).
    async fn conflict_fix(
        &self,
        id: i64,
        thread: u64,
        branch_name: &str,
        mut files: Vec<String>,
    ) -> Result<(), String> {
        let (repo, base) = (self.cfg.repo_path.clone(), self.cfg.base_branch.clone());
        let max = self.cfg.conflict_fix_rounds;
        let mut round = 0i64;
        loop {
            if round >= max {
                return Err(format!("{round}/{max} fix rounds spent"));
            }
            round += 1;
            let list = files.join(", ");
            tracing::info!(id, branch = %branch_name, files = %list, round, max, "work: conflict fix round");
            self.say(
                thread,
                &t!(
                    th: format!("🔀 merge conflict กับ `{base}` — ให้ LLM แก้ (รอบ {round}/{max})\n{list}"),
                    en: format!("🔀 Merge conflict with `{base}` — asking the model to fix it (round {round}/{max})\n{list}")
                ),
            )
            .await;
            let reply = self
                .turn_posted(
                    prompt::conflict_fix_prompt(&base, branch_name, &files),
                    thread,
                    self.cfg.impl_timeout,
                )
                .await;
            match reply {
                Some((r, posted)) if !crate::kill_job::is_error_result(&r) => {
                    if !posted {
                        self.say(thread, r.trim()).await;
                    }
                }
                _ => {
                    tracing::warn!(id, round, "work: conflict fix turn failed");
                    return Err("fix turn failed".to_owned());
                }
            }
            let (r, f) = (repo.clone(), files.clone());
            let judged = tokio::task::spawn_blocking(move || {
                let left = git::conflicted_files(&r)?;
                if !left.is_empty() {
                    return Ok::<_, String>(Some(format!("still unmerged: {}", left.join(", "))));
                }
                if git::has_markers(&r, &f)? {
                    return Ok(Some("conflict markers left".to_owned()));
                }
                Ok(None)
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()))?;
            if let Some(why) = judged {
                return Err(why);
            }
            let r = repo.clone();
            let cont = tokio::task::spawn_blocking(move || git::rebase_continue(&r))
                .await
                .unwrap_or_else(|e| Err(git::MergeError::Other(e.to_string())));
            match cont {
                Ok(()) => return Ok(()),
                Err(git::MergeError::Conflict { files: next }) => files = next,
                Err(git::MergeError::Other(e)) => {
                    return Err(format!(
                        "rebase --continue: {}",
                        common::text::clip_chars(&e, 300)
                    ));
                }
            }
        }
    }

    /// Where this card's messages go: its thread, else the main channel.
    fn channel_of(&self, id: i64) -> Option<u64> {
        self.store.get(id).and_then(|r| r.thread_id).or(self.main)
    }

    /// W12: the `sync_docs::PROMPT` turn of [`Self::run_card`]. Never fatal: a timeout, an error
    /// result or a gate reply warns and the commit goes on with whatever the tree holds.
    async fn sync_docs_turn(&self, id: i64, thread: u64, branch_name: &str) {
        self.say(
            thread,
            t!(
                th: "📚 ส่ง sync-docs ให้ LLM อัปเดต docs ก่อน commit",
                en: "📚 Sending sync-docs so the model updates the docs before the commit"
            ),
        )
        .await;
        let reply = self
            .turn(
                common::rule_hook::sync_docs::PROMPT.to_owned(),
                thread,
                self.cfg.impl_timeout,
            )
            .await;
        let reason = match &reply {
            None => Some("timed out or ended without a result"),
            Some(r) if crate::kill_job::is_error_result(r) => Some("error result"),
            Some(r) if prompt::parse_gate(r).is_some() => Some("replied with a gate"),
            Some(_) => None,
        };
        match (reason, reply) {
            (None, Some(r)) => {
                self.say(thread, prompt::strip_already_done(&r).trim())
                    .await;
            }
            (reason, _) => {
                let reason = reason.unwrap_or("no reply");
                tracing::warn!(
                    id,
                    branch = %branch_name,
                    reason,
                    next = "commit continues with the code change",
                    "work: sync-docs turn failed|skipped"
                );
                self.say(
                    thread,
                    &t!(
                        th: format!("⚠️ sync-docs ไม่สำเร็จ ({reason}) — commit ต่อด้วยโค้ดที่แก้แล้ว"),
                        en: format!("⚠️ sync-docs did not finish ({reason}) — committing the code change anyway")
                    ),
                )
                .await;
            }
        }
    }

    /// One backend turn off the async runtime; None (job killed) when it outlives `limit`.
    async fn turn(&self, prompt: String, channel: u64, limit: Duration) -> Option<String> {
        self.turn_posted(prompt, channel, limit)
            .await
            .map(|(r, _)| r)
    }

    /// As [`Self::turn`], plus whether the reply is already in the thread: the job path posts it
    /// itself, so the caller must not `say` it again (fallback `host.run` posts nothing).
    async fn turn_posted(
        &self,
        prompt: String,
        channel: u64,
        limit: Duration,
    ) -> Option<(String, bool)> {
        // Owner 2026-11-20: the thread shows the prompt the bot sent, before the turn runs.
        // ROADMAP3 M3: always the whole prompt as `prompt.md` under a one-line caption.
        if self.cfg.show_prompt {
            let msg = Message {
                content: prompt::echo(),
                files: vec![File {
                    name: "prompt.md".to_owned(),
                    bytes: prompt.as_bytes().to_vec(),
                }],
                ..Message::default()
            };
            self.send(channel, &msg).await;
        }
        // Owner 2026-11-20: a work turn runs as a normal job when the host has one, so the thread
        // shows the same ⏳ progress card, phases and usage bar as a message the owner sends.
        if let Some((job, done)) = self.host.start_job(channel, &prompt) {
            tracing::info!(
                channel,
                backend = %self.cfg.backend,
                job = %job,
                progress = true,
                "work: turn start"
            );
            let (host, kill_id) = (self.host.clone(), job.clone());
            let kill = Box::new(move || host.kill_job(&kill_id));
            return match crate::card_job::await_turn(done, limit, kill).await {
                TurnOutcome::Done(reply) => Some((reply, true)),
                TurnOutcome::Failed(reply) => {
                    // The job posted the failure into the thread already.
                    tracing::warn!(channel, job = %job, reply = %reply, "work: turn failed");
                    // An auth failure is handed to the caller, which parks the card (D4).
                    reply
                        .starts_with(crate::auth_alert::AUTH_MARK)
                        .then_some((reply, true))
                }
                TurnOutcome::Dropped => {
                    tracing::warn!(channel, job = %job, "work: turn ended without a result");
                    None
                }
                TurnOutcome::TimedOut => {
                    tracing::warn!(channel, job = %job, secs = limit.as_secs(), "work: turn timed out, killed");
                    None
                }
            };
        }
        let job = crate::jobs::new_job_id();
        let (host, backend, job_id) = (self.host.clone(), self.cfg.backend.clone(), job.clone());
        tracing::info!(channel, backend = %backend, job = %job, "work: turn start");
        let task =
            tokio::task::spawn_blocking(move || host.run(&backend, &prompt, channel, &job_id));
        match tokio::time::timeout(limit, task).await {
            Ok(Ok(reply)) => Some((reply, false)),
            Ok(Err(e)) => {
                tracing::error!(channel, job = %job, error = %e, "work: turn panicked");
                Some((format!("❌ backend turn crashed: {e}"), false))
            }
            Err(_) => {
                tracing::warn!(channel, job = %job, secs = limit.as_secs(), "work: turn timed out, killing");
                let host = self.host.clone();
                let _ = tokio::task::spawn_blocking(move || host.kill_job(&job)).await;
                None
            }
        }
    }

    // ── Rank / settle ──

    /// The AI build order of a batch; None for fewer than 2 cards or an unusable reply.
    pub async fn rank_batch(
        &self,
        batch: &[WorkItem],
        parent: Option<&WorkItem>,
    ) -> Option<Vec<WorkItem>> {
        if batch.len() < 2 {
            return None;
        }
        let channel = rank_channel(batch);
        if let Err(e) = self.host.prepare_session(channel) {
            tracing::warn!(channel, error = %e, "work: rank skipped, no session");
            return None;
        }
        let reply = self
            .turn(
                prompt::rank_prompt(batch, parent),
                channel,
                self.cfg.rank_timeout,
            )
            .await?;
        if crate::kill_job::is_error_result(&reply)
            || reply.starts_with(crate::auth_alert::AUTH_MARK)
        {
            tracing::warn!(
                channel,
                reason = "error reply",
                "work: rank fallback to AzDO order"
            );
            return None;
        }
        let order = parse_rank_order(&reply, batch);
        match &order {
            Some(o) => {
                tracing::info!(order = ?o.iter().map(|c| c.id).collect::<Vec<_>>(), "work: batch ranked")
            }
            None => tracing::warn!(
                reason = "not a clean permutation",
                "work: rank fallback to AzDO order"
            ),
        }
        order
    }

    /// Whether the parent's card set has been stable for `AZDO_SETTLE_SECONDS` (or seen for
    /// `AZDO_SETTLE_MAX_SECONDS`); else the seconds left.
    pub fn settle_ready(&self, key: i64, ids: &[i64], mono: f64) -> (bool, i64) {
        let settle = self.cfg.settle.as_secs_f64();
        if settle <= 0.0 {
            return (true, 0);
        }
        let max = self.cfg.settle_max.as_secs_f64();
        let mut sorted = ids.to_vec();
        sorted.sort_unstable();
        let mut watches = self.watches.lock().unwrap_or_else(PoisonError::into_inner);
        let w = watches.entry(key).or_insert_with(|| Watch {
            ids: sorted.clone(),
            changed_at: mono,
            first_seen: mono,
        });
        if w.ids != sorted {
            tracing::info!(parent = key, ids = ?sorted, "work: settle window reset");
            w.ids = sorted;
            w.changed_at = mono;
        }
        let (stable, age) = (mono - w.changed_at, mono - w.first_seen);
        if stable >= settle || age >= max {
            return (true, 0);
        }
        (false, (settle - stable).min(max - age).ceil() as i64)
    }

    // ── Poll ──

    /// The `AZDO_*` settings a poll or `!work now` needs; the owner-facing reason when one is
    /// missing.
    fn not_ready(&self) -> Option<String> {
        if !self.cfg.azdo.configured() {
            tracing::warn!(reason = "not configured", "work: poll skipped");
            return Some(t!(
                th: "Azure DevOps ยังไม่ได้ตั้งค่า (ต้องมี AZDO_ORG_URL, AZDO_PROJECT, AZDO_PAT)",
                en: "Azure DevOps is not configured (AZDO_ORG_URL, AZDO_PROJECT, AZDO_PAT are required)"
            )
            .into());
        }
        if self.cfg.repo_path.trim().is_empty() {
            tracing::warn!(reason = "no AZDO_REPO_PATH", "work: poll skipped");
            return Some(
                t!(
                    th: "AZDO_REPO_PATH ยังไม่ได้ตั้ง — ไม่รู้จะให้ backend อ่าน repo ไหน",
                    en: "AZDO_REPO_PATH is not set — no repo for the backend to read"
                )
                .into(),
            );
        }
        None
    }

    /// `fetch_work_plan` (current sprint only: the auto loop), with the auth notice posted once;
    /// Err = the summary line.
    async fn work_plan(&self) -> Result<Vec<WorkPlanGroup>, String> {
        self.azdo_read(self.azdo.fetch_work_plan()).await
    }

    /// One AzDO read with the auth notice posted once; Err = the summary line.
    async fn azdo_read<T>(
        &self,
        read: impl Future<Output = Result<T, AzdoError>>,
    ) -> Result<T, String> {
        match read.await {
            Ok(value) => {
                self.auth_reported.store(false, Ordering::SeqCst);
                Ok(value)
            }
            Err(AzdoError::Auth(e)) => {
                self.report_auth(&e).await;
                Err(t!(th: format!("PAT ใช้ไม่ได้: {e}"), en: format!("PAT unusable: {e}")))
            }
            Err(e) => {
                tracing::error!(error = %e, "work: AzDO read failed");
                Err(t!(
                    th: format!("อ่าน Azure DevOps ไม่สำเร็จ: {e}"),
                    en: format!("Could not read Azure DevOps: {e}")
                ))
            }
        }
    }

    /// ERROR line plus one `🔑` notice in the main channel until a read succeeds again.
    async fn report_auth(&self, e: &str) {
        tracing::error!(error = %e, "work: AzDO auth failed");
        if !self.auth_reported.swap(true, Ordering::SeqCst)
            && let Some(main) = self.main
        {
            self.say(main, &format!("🔑 Azure DevOps: {e}")).await;
        }
    }

    /// One automatic poll pass at `now` (local time) and `mono` (settle clock); the summary line.
    /// `force` ignores work hours, the settle window and the rank turn (the pick rule stays).
    pub async fn poll_at(&self, force: bool, mono: f64, now: NaiveDateTime) -> String {
        if let Some(reason) = self.not_ready() {
            return reason;
        }
        if !force && !within_work_hours(&self.cfg, now) {
            tracing::info!(reason = "outside work hours", "work: poll skipped");
            return t!(
                th: "อยู่นอกเวลาทำงาน — ข้ามรอบนี้",
                en: "Outside work hours — skipping this round"
            )
            .into();
        }
        let Ok(_guard) = self.poll_lock.try_lock() else {
            tracing::warn!(reason = "previous poll running", "work: poll skipped");
            return t!(
                th: "รอบก่อนยังไม่เสร็จ — ข้ามรอบนี้",
                en: "The previous round is not finished — skipping this round"
            )
            .into();
        };
        // Update swap / idle restart wait while a card runs (WI-403794 killed between turns, 2026-12-11).
        let _busy = common::busy::hold("work-card");
        tracing::info!(force, "work: poll start");
        let groups = match self.work_plan().await {
            Ok(groups) => groups,
            Err(summary) => return summary,
        };
        self.poll_groups(groups, force, mono).await
    }

    async fn poll_groups(&self, groups: Vec<WorkPlanGroup>, force: bool, mono: f64) -> String {
        // ROADMAP §1 P2: the cards the two watchers ran this poll; `auto_groups` skips them so a
        // forced poll never runs one card twice.
        let mut handled = self.watch_reviews().await;
        let reviews = handled.len();
        let resumed = self.watch_waits().await;
        let parked = resumed.len();
        handled.extend(resumed);
        // The child of one of my cards is open work too (it is the card the loop writes to).
        let open: HashSet<i64> = groups
            .iter()
            .flat_map(|g| {
                g.mine
                    .iter()
                    .map(|c| c.id)
                    .chain(g.children.iter().map(|c| c.id))
            })
            .collect();
        for row in self.store.all_rows() {
            if STALEABLE.contains(&row.status.as_str()) && !open.contains(&row.work_item_id) {
                tracing::info!(id = row.work_item_id, "work: card stale");
                self.patch(
                    row.work_item_id,
                    &Patch::status(STALE, "no longer assigned / open in the sprint"),
                );
            }
        }
        let mut summary = self.auto_groups(groups, force, mono, &handled).await;
        if reviews > 0 {
            summary.push_str(&t!(
                th: format!("\nตรวจการ์ด Code Review {reviews} ใบ: ได้ Impediment"),
                en: format!("\nChecked {reviews} Code Review card(s): Impediment found")
            ));
        }
        if parked > 0 {
            summary.push_str(&t!(
                th: format!("\nหยิบการ์ดที่ค้างอยู่ {parked} ใบกลับมาทำต่อ"),
                en: format!("\nResumed {parked} parked card(s)")
            ));
        }
        summary
    }

    /// Deploy watcher (docs/designs/work-deploy-decouple.md D1): one [`Work::deploy_tick`] every
    /// `deploy_poll_seconds`, at any hour, off `poll_lock`.
    pub async fn deploy_loop(self: Arc<Self>) {
        let every = Duration::from_secs(self.cfg.deploy_poll_seconds);
        tracing::info!(secs = every.as_secs(), "work: deploy loop start");
        loop {
            self.deploy_tick().await;
            tokio::time::sleep(every).await;
        }
    }

    /// One deploy check under `deploy_lock` (never `poll_lock`: a running card must not starve it).
    pub async fn deploy_tick(&self) {
        let _guard = self.deploy_lock.lock().await;
        self.watch_deploys().await;
    }

    /// Deploy gate (docs/designs/work-deploy-gate.md, v2 work-deploy-decouple.md D2/D3): every
    /// [`DEPLOYING`] row, grouped by commit sha (a group's children move together). One builds
    /// list per tick; every base-branch build whose `sourceVersion` contains the sha goes to
    /// [`deploy_verdict`] (newest first). Stages are read oldest (own) build first, at most
    /// [`DEPLOY_STAGE_READS`] uncached reads per sha, stopping at the first green one; a build
    /// not read this tick counts as running (`unread`). One build moving more
    /// than one card posts one summary line in the main channel. Gate off with rows still
    /// `deploying` (the owner turned it off): they go to Code Review at once.
    async fn watch_deploys(&self) {
        let rows = self.store.rows_with_status(DEPLOYING);
        if rows.is_empty() {
            return;
        }
        let mut by_sha: Vec<(String, Vec<Row>)> = Vec::new();
        for row in rows {
            let sha = row.sha.clone().unwrap_or_default(); // silent-ok: arm_deploy always writes it; empty = fails below
            match by_sha.iter_mut().find(|(s, _)| *s == sha) {
                Some((_, list)) => list.push(row),
                None => by_sha.push((sha, vec![row])),
            }
        }
        if self.cfg.deploy_pipeline_id <= 0 {
            for (sha, rows) in by_sha {
                tracing::info!(ids = ?rows.iter().map(|r| r.work_item_id).collect::<Vec<_>>(), sha = %sha, reason = "gate off", "work: deploy passed");
                self.deploy_review(&rows, None).await;
            }
            return;
        }
        let now = now_ts();
        let armed: HashMap<i64, f64> = by_sha
            .iter()
            .flat_map(|(_, rows)| rows.iter())
            .map(|r| {
                let at = self.store.updated_at(r.work_item_id).unwrap_or(now); // silent-ok: read error logged by updated_at
                (r.work_item_id, at)
            })
            .collect();
        // ponytail: one day of look-back before the oldest arm time (the build is queued by the
        // push, before the row is armed; a re-armed row may wait on an older, re-run build). The
        // ancestor check is what decides; widen it if a re-run older than a day must count.
        let oldest = armed.values().copied().fold(now, f64::min) - 86_400.0;
        let min_time = chrono::DateTime::from_timestamp(oldest as i64, 0)
            .map(|t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string())
            .unwrap_or_default(); // silent-ok: out-of-range clock = no lower bound
        let builds = match self
            .azdo
            .builds_for(
                self.cfg.deploy_pipeline_id,
                &self.cfg.base_branch,
                &min_time,
            )
            .await
        {
            Ok(b) => {
                // Builds gone from the list are no longer read: drop their cache entries.
                let live: HashSet<i64> = b.iter().map(|b| b.id).collect();
                self.deploy_stages
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .retain(|id, _| live.contains(id));
                self.deploy_unfound
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .retain(|id| live.contains(id));
                b
            }
            Err(e) => {
                if let AzdoError::Auth(msg) = &e {
                    self.report_auth(msg).await;
                }
                tracing::warn!(pipeline = self.cfg.deploy_pipeline_id, branch = %self.cfg.base_branch, min_time = %min_time, error = %e, next = "rows stay deploying, next poll retries", "work: builds read failed");
                // No list = no containing build: every row waits.
                Vec::new()
            }
        };
        let mut fetched = false;
        // One timeline read per build per tick: a green build containing many shas is read once.
        let mut stages: HashMap<i64, StageRead> = HashMap::new();
        // Build id -> cards it moved to Code Review this tick (D3 summary line).
        let mut moved: Vec<(i64, Vec<i64>)> = Vec::new();
        for (sha, rows) in by_sha {
            let ids: Vec<i64> = rows.iter().map(|r| r.work_item_id).collect();
            let found = self.deploy_builds(&sha, &builds, &mut fetched).await;
            let mut read: HashMap<i64, StageRead> = HashMap::new();
            let mut fresh = 0;
            // Oldest (the sha's own build) first: a green own build passes before any newer one
            // is read, and the read cap never drops it.
            for b in found.iter().rev() {
                let listed = format!("{}/{}", b.status, b.result);
                let cached = stages.get(&b.id).cloned().or_else(|| {
                    self.deploy_stages
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get(&b.id)
                        .filter(|(seen, _)| *seen == listed)
                        .map(|(_, s)| s.clone())
                });
                let stage: StageRead = if let Some(s) = cached {
                    s
                } else if fresh >= DEPLOY_STAGE_READS {
                    continue;
                } else {
                    fresh += 1;
                    match self.azdo.build_stage(b.id, &self.cfg.deploy_stage).await {
                        Ok(azdo::Timeline { stage: s, names }) => {
                            if s.is_none() && !names.is_empty() {
                                let first = self
                                    .deploy_unfound
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .insert(b.id);
                                if first {
                                    tracing::warn!(ids = ?ids, sha = %sha, build = b.id, stage = %self.cfg.deploy_stage, records = %names, next = "check [azdo] deploy_stage against these record names; the row waits for a green build or `!work deploy <id>`", "work: deploy stage not found");
                                }
                            }
                            let done = b.status.eq_ignore_ascii_case("completed")
                                || s.as_ref().is_some_and(azdo::StageState::completed);
                            let read = s;
                            if done {
                                self.deploy_stages
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .insert(b.id, (listed, read.clone()));
                            }
                            stages.insert(b.id, read.clone());
                            read
                        }
                        Err(e) => {
                            if let AzdoError::Auth(msg) = &e {
                                self.report_auth(msg).await;
                            }
                            tracing::warn!(ids = ?ids, sha = %sha, build = b.id, error = %e, next = "build counts as running, next tick retries", "work: builds read failed");
                            // Unknown = still running: a read error never passes a row.
                            Some(azdo::StageState {
                                state: "unknown".into(),
                                result: String::new(),
                            })
                        }
                    }
                };
                let green = stage.as_ref().is_some_and(azdo::StageState::succeeded);
                read.insert(b.id, stage);
                if green {
                    // Pass already decided: newer builds need no timeline read.
                    break;
                }
            }
            // deploy_verdict's contract: every containing build, newest first.
            let containing: Vec<(azdo::Build, Option<azdo::StageState>)> = found
                .iter()
                .map(|b| {
                    let stage = read.remove(&b.id).unwrap_or_else(|| {
                        // silent-ok: not read this tick (cap or a green older build); counts as running
                        Some(azdo::StageState {
                            state: "unread".into(),
                            result: String::new(),
                        })
                    });
                    ((*b).clone(), stage)
                })
                .collect();
            let armed_at = ids
                .iter()
                .filter_map(|id| armed.get(id))
                .copied()
                .fold(now, f64::min);
            match deploy_verdict(&containing) {
                DeployVerdict::Pass { build } => {
                    tracing::info!(ids = ?ids, sha = %sha, build, containing = containing.len(), "work: deploy passed");
                    let reviewed = self.deploy_review(&rows, Some(build)).await;
                    self.forget_deploy(&sha);
                    self.deploy_cancel(&rows, &ids, &sha, build, &builds).await;
                    match moved.iter_mut().find(|(b, _)| *b == build) {
                        Some((_, list)) => list.extend(reviewed),
                        None => moved.push((build, reviewed)),
                    }
                }
                DeployVerdict::Wait => {
                    for failure in deploy_failures(&containing) {
                        self.deploy_build_failed(&rows, &sha, &failure).await;
                    }
                    let seen = if containing.is_empty() {
                        "-".to_owned()
                    } else {
                        containing
                            .iter()
                            .map(|(b, s)| {
                                let stage = s.as_ref().map_or_else(
                                    || "-".to_owned(),
                                    |s| format!("{}:{}", s.state, s.result),
                                );
                                format!("{}/{}/{stage}", b.id, b.status)
                            })
                            .collect::<Vec<_>>()
                            .join(",")
                    };
                    let changed = self
                        .deploy_seen
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(sha.clone(), seen.clone())
                        .is_none_or(|old| old != seen);
                    if changed {
                        tracing::info!(ids = ?ids, sha = %sha, builds = %seen, waited_s = (now - armed_at) as i64, "work: deploy wait");
                    }
                }
            }
        }
        for (build, ids) in moved {
            if ids.len() < 2 {
                continue;
            }
            tracing::info!(build, ids = ?ids, "work: deploy batch moved");
            let Some(main) = self.main else {
                continue;
            };
            let list = format!(
                "WI {}",
                ids.iter()
                    .map(|c| format!("#{c}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            let state = &self.cfg.code_review_state;
            self.say(
                main,
                &t!(
                    th: format!("🚀 build {build}: {list} → {state} แล้ว"),
                    en: format!("🚀 build {build}: {list} → {state}")
                ),
            )
            .await;
        }
    }

    /// Blame text of a failure first seen in a later build on `source`: the work item whose
    /// deploy row carries that commit, else the sha alone.
    fn blame(&self, source: &str) -> String {
        let short = source.get(..9).unwrap_or(source);
        let id = self
            .store
            .all_rows()
            .into_iter()
            .find(|r| {
                r.sha
                    .as_deref()
                    .is_some_and(|s| !s.is_empty() && source.starts_with(s))
            })
            .map(|r| r.work_item_id);
        match id {
            Some(id) => format!("broken after WI #{id} (sha {short})"),
            None => format!("broken after sha {short}"),
        }
    }

    /// After a pass: cancel `build` once when the switch is on, it is the rows' own build (the
    /// merge sha in `note`) and it has not completed (docs/designs/work-deploy-cancel.md).
    async fn deploy_cancel(
        &self,
        rows: &[Row],
        ids: &[i64],
        sha: &str,
        build: i64,
        builds: &[azdo::Build],
    ) {
        if !self.cfg.deploy_cancel_after_pass {
            return;
        }
        let own = rows
            .iter()
            .filter_map(|r| r.note.as_deref())
            .find_map(|merge| own_build(builds, merge));
        let Some(own) = own.filter(|b| b.id == build) else {
            tracing::info!(ids = ?ids, sha = %sha, build, reason = "no own build", "work: deploy cancel skipped");
            return;
        };
        if own.status.eq_ignore_ascii_case("completed") {
            tracing::info!(ids = ?ids, sha = %sha, build, reason = "completed", "work: deploy cancel skipped");
            return;
        }
        let queued = self
            .deploy_queued
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&build);
        if queued {
            tracing::info!(ids = ?ids, sha = %sha, build, reason = "queued by !work deploy", "work: deploy cancel skipped");
            return;
        }
        let first = self
            .deploy_cancelled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(build);
        if !first {
            return;
        }
        match self.azdo.cancel_build(build).await {
            Ok(()) => {
                tracing::info!(build, ids = ?ids, sha = %sha, "work: deploy build cancelled");
                let thread = rows.iter().find_map(|r| r.thread_id).or(self.main);
                if let Some(thread) = thread {
                    let stage = &self.cfg.deploy_stage;
                    self.say(
                        thread,
                        &t!(
                            th: format!("🛑 ยกเลิก build {build} แล้ว หลัง {stage} ผ่าน"),
                            en: format!("🛑 build {build} cancelled after {stage} passed")
                        ),
                    )
                    .await;
                }
            }
            Err(e) => {
                if let AzdoError::Auth(msg) = &e {
                    self.report_auth(msg).await;
                }
                tracing::warn!(build, ids = ?ids, sha = %sha, error = %e, next = "needs Build (Read & execute) on the PAT; card already in Code Review", "work: deploy cancel failed");
            }
        }
    }

    fn forget_deploy(&self, sha: &str) {
        self.deploy_seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(sha);
        self.deploy_failed_seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(s, _)| s != sha);
    }

    /// The `builds` whose `sourceVersion` has `sha` as an ancestor, in the list's order (newest
    /// first; the last is the sha's own build). A commit git does not know yet gets one
    /// `git fetch origin` per tick (`fetched`; remote refs only, never the work tree).
    async fn deploy_builds<'b>(
        &self,
        sha: &str,
        builds: &'b [azdo::Build],
        fetched: &mut bool,
    ) -> Vec<&'b azdo::Build> {
        // ponytail: one ancestor check per listed build (<= 50) per sha per tick; cache the
        // answers per (sha, build) if a big batch makes the tick slow.
        let mut found = Vec::new();
        for b in builds {
            if b.source_version.is_empty() {
                continue;
            }
            let ask = |repo: String, sha: String, of: String| async move {
                tokio::task::spawn_blocking(move || git::is_ancestor(&repo, &sha, &of))
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()))
            };
            let (repo, s, of) = (
                self.cfg.repo_path.clone(),
                sha.to_owned(),
                b.source_version.clone(),
            );
            let mut answer = ask(repo.clone(), s.clone(), of.clone()).await;
            if answer.is_err() && !*fetched {
                *fetched = true;
                let r = repo.clone();
                let got = tokio::task::spawn_blocking(move || git::fetch_origin(&r))
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));
                if let Err(e) = got {
                    tracing::warn!(repo = %repo, error = %e, "work: deploy fetch failed");
                }
                answer = ask(repo, s, of).await;
            }
            match answer {
                Ok(true) => found.push(b),
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(sha, build = b.id, source = %b.source_version, error = %e, next = "build skipped", "work: deploy ancestor check failed");
                }
            }
        }
        found
    }

    /// The stage passed (or the gate is off): Code Review (+ `review_fields` on bug children) in
    /// one PATCH per row, rows `codes_review` with the read-back rev, one thread message.
    /// Returns the cards now in Code Review.
    async fn deploy_review(&self, rows: &[Row], build: Option<i64>) -> Vec<i64> {
        let Some(first) = rows.first() else {
            return Vec::new();
        };
        let head = first.group_id.unwrap_or(first.work_item_id);
        let thread = rows.iter().find_map(|r| r.thread_id).or(self.main);
        let children: Vec<(i64, bool)> = rows
            .iter()
            .map(|r| {
                let item = WorkItem {
                    work_item_type: r.work_item_type.clone(),
                    ..WorkItem::default()
                };
                (r.work_item_id, prompt::is_bug(&item))
            })
            .collect();
        let (reviewed, reread) = self
            .send_to_review(
                head,
                first.group_id.is_some(),
                thread.unwrap_or_default(), // silent-ok: no thread nor main = the say calls no-op
                &children,
            )
            .await;
        for r in rows.iter().filter(|r| reviewed.contains(&r.work_item_id)) {
            self.patch(
                r.work_item_id,
                &Patch {
                    status: Some(CODES_REVIEW.into()),
                    note: Some(String::new()),
                    rev: Some(reread.get(&r.work_item_id).copied().unwrap_or(r.rev)),
                    ..Patch::default()
                },
            );
        }
        let Some(thread) = thread else {
            return reviewed;
        };
        if !reviewed.is_empty() {
            let list = reviewed
                .iter()
                .map(|c| format!("WI #{c}"))
                .collect::<Vec<_>>()
                .join(", ");
            let build = build.map_or_else(String::new, |b| {
                format!(" · build {}", self.azdo.build_url(b))
            });
            self.say(
                thread,
                &t!(
                    th: format!("### 🔍 ส่งรีวิวแล้ว — {list}\nCI stage \"{}\" ผ่านแล้ว · สถานะการ์ด: `{}`{build}", self.cfg.deploy_stage, self.cfg.code_review_state),
                    en: format!("### 🔍 Sent for review — {list}\nCI stage \"{}\" passed · card state: `{}`{build}", self.cfg.deploy_stage, self.cfg.code_review_state)
                ),
            )
            .await;
        }
        let ids: Vec<i64> = rows.iter().map(|r| r.work_item_id).collect();
        self.say_not_reviewed(thread, &ids, &reviewed).await;
        reviewed
    }

    /// A containing build ended failed ([`deploy_failures`]): rows stay `deploying` (owner
    /// 2026-12-09: no fail, no re-run, no timeout). Once per `(sha, build)`: one INFO line and
    /// one thread message with the build link and the blame (`this card` /
    /// `broken after WI #<id> (sha <later>)`); the card waits for a green containing build or
    /// `!work deploy <id>`.
    async fn deploy_build_failed(&self, rows: &[Row], sha: &str, failure: &DeployFailure) {
        let first = self
            .deploy_failed_seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((sha.to_owned(), failure.build));
        if !first {
            return;
        }
        let ids: Vec<i64> = rows.iter().map(|r| r.work_item_id).collect();
        let blame = match &failure.culprit {
            Culprit::Own => "this card".to_owned(),
            Culprit::Later(source) => self.blame(source),
        };
        let (build, result) = (failure.build, &failure.result);
        tracing::info!(ids = ?ids, sha, build, result = %result, blame = %blame, stage = %self.cfg.deploy_stage, pipeline = self.cfg.deploy_pipeline_id, next = "rows stay deploying until a green containing build or `!work deploy <id>`", "work: deploy build failed, waiting");
        let Some(thread) = rows.iter().find_map(|r| r.thread_id).or(self.main) else {
            return;
        };
        let url = self.azdo.build_url(build);
        let id = ids.first().copied().unwrap_or_default(); // silent-ok: rows is never empty here
        self.say(
            thread,
            &t!(
                th: format!(
                    "⚠️ CI stage \"{}\" ไม่ผ่านใน build {build} (`{result}` · {blame})\ncommit `{sha}` · build: {url}\nการ์ดยังรอ build ที่มี commit นี้ผ่าน หรือสั่ง `!work deploy {id}`",
                    self.cfg.deploy_stage
                ),
                en: format!(
                    "⚠️ CI stage \"{}\" failed in build {build} (`{result}` · {blame})\ncommit `{sha}` · build: {url}\nThe card keeps waiting for a green build with this commit, or `!work deploy {id}`",
                    self.cfg.deploy_stage
                )
            ),
        )
        .await;
    }

    /// `!work deploy <id>`: a `deploying` row (or a legacy `failed` deploy-gate row) and every
    /// such row of the same commit go back to `deploying` (fresh `updated_at`, the sha's failure
    /// notices forgotten), then the caller runs one gate check. It never passes a card: only a
    /// green containing build does.
    fn rearm_deploy(&self, arg: &str) -> Result<Vec<i64>, String> {
        self.deploy_gate_on()?;
        let Some(id) = arg
            .trim()
            .trim_start_matches('#')
            .parse::<i64>()
            .ok()
            .filter(|v| *v > 0)
        else {
            return Err(
                t!(th: "ใช้: `!work deploy <WI id>`", en: "Usage: `!work deploy <WI id>`").into(),
            );
        };
        let row = self.store.get(id);
        let Some(row) =
            row.filter(|r| is_deploy_row(r) && r.sha.as_deref().is_some_and(|s| !s.is_empty()))
        else {
            return Err(t!(
                th: format!("WI #{id} ไม่ได้รอ/พลาด deploy gate"),
                en: format!("WI #{id} is not waiting on or failed by the deploy gate")
            ));
        };
        Ok(self.rearm_row(&row, "id"))
    }

    /// The `!work deploy` refusal when the gate is off (`deploy_pipeline_id <= 0`).
    fn deploy_gate_on(&self) -> Result<(), String> {
        if self.cfg.deploy_pipeline_id <= 0 {
            return Err(t!(
                th: "ไม่ได้เปิด deploy gate (`deploy_pipeline_id = 0`)",
                en: "The deploy gate is off (`deploy_pipeline_id = 0`)"
            )
            .into());
        }
        Ok(())
    }

    /// `!work deploy` / `!work deploy last`: queues a new run of the deploy pipeline on the head
    /// of the base branch (anyone's commit, even one already green: restarts the service).
    /// Returns the reply text. The queued id joins `deploy_queued` so the cancel-after-pass
    /// switch never cancels it.
    async fn redeploy_latest(&self) -> Result<String, String> {
        self.deploy_gate_on().inspect_err(|why| {
            tracing::warn!(reason = %why, next = "set [azdo] deploy_pipeline_id", "work: redeploy refused");
        })?;
        let (pipeline, branch) = (self.cfg.deploy_pipeline_id, &self.cfg.base_branch);
        match self.azdo.queue_build(pipeline, branch).await {
            Ok(b) => {
                self.deploy_queued
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(b.id);
                let sha7: String = b.source_version.chars().take(7).collect();
                tracing::info!(build = b.id, sha = %b.source_version, branch = %branch, pipeline, "work: redeploy queued");
                let url = self.azdo.build_url(b.id);
                let sha = if sha7.is_empty() {
                    "?".to_owned()
                } else {
                    sha7
                };
                Ok(t!(
                    th: format!("🚀 สั่ง deploy ใหม่แล้ว: build {} · `{branch}` @ `{sha}` · {url}", b.id),
                    en: format!("🚀 Redeploy queued: build {} · `{branch}` @ `{sha}` · {url}", b.id)
                ))
            }
            Err(e) => {
                if let AzdoError::Auth(msg) = &e {
                    self.report_auth(msg).await;
                }
                tracing::warn!(pipeline, branch = %branch, error = %e, next = "needs Build (Read & execute) on the PAT; nothing queued, owner may retry `!work deploy`", "work: redeploy failed");
                Err(t!(
                    th: format!("สั่ง deploy ใหม่ไม่สำเร็จ: {e}"),
                    en: format!("Redeploy failed: {e}")
                ))
            }
        }
    }

    /// Re-arms `row` (a deploy row with a non-empty sha) and every deploy row of its commit;
    /// returns their ids. `via` = which `!work deploy` form picked it (`id`).
    fn rearm_row(&self, row: &Row, via: &str) -> Vec<i64> {
        let id = row.work_item_id;
        let sha = row.sha.clone().unwrap_or_default(); // silent-ok: callers pass only rows with a non-empty sha
        let ids: Vec<i64> = self
            .store
            .all_rows()
            .into_iter()
            .filter(|r| r.sha.as_deref() == Some(sha.as_str()) && is_deploy_row(r))
            .map(|r| r.work_item_id)
            .collect();
        for c in &ids {
            self.patch(*c, &Patch::status(DEPLOYING, "re-armed by !work deploy"));
        }
        self.forget_deploy(&sha);
        tracing::info!(id, ids = ?ids, sha = %sha, via, "work: deploy re-armed");
        ids
    }

    /// The cards the reviewer sent back with Impediment: reads the card again and runs the whole
    /// loop on it. Returns the ids picked up. G6: rows of a `!work now` group (`group_id`) are
    /// judged one by one, then a group gets ONE fix round for its Impediment children and one
    /// notice once its last child is Done.
    async fn watch_reviews(&self) -> HashSet<i64> {
        let mut picked = HashSet::new();
        let mut fixes: Vec<(i64, Vec<Target>)> = Vec::new();
        let mut finished: Vec<i64> = Vec::new();
        for row in self.store.rows_with_status(CODES_REVIEW) {
            let id = row.work_item_id;
            let item = match self.azdo.fetch_by_ids(&[id]).await {
                Ok(items) if !items.is_empty() => items.into_iter().next().unwrap_or_default(), // silent-ok: non-empty checked by the guard
                Ok(_) => {
                    tracing::warn!(id, reason = "not returned", "work: review re-check skipped");
                    continue;
                }
                Err(e) => {
                    tracing::warn!(id, error = %e, "work: review re-check skipped");
                    continue;
                }
            };
            let state = item.state.trim();
            if state.eq_ignore_ascii_case(&self.cfg.done_state) {
                tracing::info!(id, state, group = ?row.group_id, "work: card done");
                self.patch(id, &Patch::status(DONE, ""));
                if let Some(group) = row.group_id {
                    if !finished.contains(&group) {
                        finished.push(group);
                    }
                    continue;
                }
                let text = t!(
                    th: format!("✅ WI #{id} ถูกปิดเป็น `{}` แล้ว — จบงานนี้", self.cfg.done_state),
                    en: format!("✅ WI #{id} was closed as `{}` — this card is done", self.cfg.done_state)
                );
                // W13: the thread goes away with the card; the Done line moves to main.
                let channel = if self.delete_done_thread(&[id], row.thread_id).await {
                    self.main
                } else {
                    self.channel_of(id)
                };
                if let Some(channel) = channel {
                    self.say(channel, &text).await;
                }
                continue;
            }
            if !self
                .cfg
                .impediment_states
                .iter()
                .any(|s| s.eq_ignore_ascii_case(state))
            {
                continue;
            }
            tracing::info!(id, state, attempts = row.attempts, "work: card impediment");
            // Owner 2026-11-20: a card sent back with nothing written since the bot set it to
            // Code Review is polled again, not worked again — the reviewer may not have written
            // the feedback yet. `rev` moves on any field edit or comment, so one comparison
            // covers both.
            let comments = self.comments_of(id).await;
            let fresh: Vec<Comment> = comments
                .iter()
                .filter(|c| c.id > row.last_comment_id)
                .cloned()
                .collect();
            if fresh.is_empty() && item.rev <= row.rev {
                tracing::info!(
                    id,
                    rev = item.rev,
                    seen_rev = row.rev,
                    last_comment_id = row.last_comment_id,
                    "work: impediment without new content, waiting"
                );
                continue;
            }
            picked.insert(id);
            let attempts = row.attempts + 1;
            if attempts > self.cfg.max_attempts {
                tracing::warn!(
                    id,
                    attempts,
                    cap = self.cfg.max_attempts,
                    "work: attempts exhausted"
                );
                if let Some(channel) = self.channel_of(id) {
                    self.say(
                        channel,
                        &t!(
                            th: format!(
                                "❌ WI #{id} กลับมาเป็น `{state}` ครบ {} รอบแล้ว — หยุดแก้ ต้องให้คนดูเอง",
                                self.cfg.max_attempts
                            ),
                            en: format!(
                                "❌ WI #{id} came back as `{state}` {} times — stopping, a human has to look at it",
                                self.cfg.max_attempts
                            )
                        ),
                    )
                    .await;
                }
                self.fail(id, "impediment attempts exhausted");
                if let Some(group) = row.group_id
                    && !finished.contains(&group)
                {
                    finished.push(group);
                }
                continue;
            }
            if let Some(group) = row.group_id {
                let target = Target {
                    item,
                    comments: fresh,
                    attempts,
                };
                match fixes.iter_mut().find(|(g, _)| *g == group) {
                    Some((_, list)) => list.push(target),
                    None => fixes.push((group, vec![target])),
                }
                continue;
            }
            let parent = match item.parent_id {
                Some(pid) => match self.azdo.fetch_by_ids(&[pid]).await {
                    Ok(items) => items.into_iter().next(),
                    Err(e) => {
                        tracing::warn!(id, parent = pid, error = %e, "work: parent read failed");
                        None
                    }
                },
                None => None,
            };
            let parent_comments = match parent.as_ref() {
                Some(p) => self.comments_of(p.id).await,
                None => Vec::new(),
            };
            self.run_card(
                &item,
                parent.as_ref(),
                &fresh,
                &parent_comments,
                attempts,
                None,
            )
            .await;
        }
        for group in finished {
            self.group_done_notice(group).await;
        }
        for (group, targets) in fixes {
            tracing::info!(
                parent = group,
                targets = ?targets.iter().map(|t| t.item.id).collect::<Vec<_>>(),
                attempts = ?targets.iter().map(|t| t.attempts).collect::<Vec<_>>(),
                "work: group fix round"
            );
            self.rerun_group(group, targets, None).await;
        }
        picked
    }

    /// G6: one notice once a group is finished = no row still active (a fix round's rows are
    /// still `codes_review` here) and at least one `done`; `failed` / `stale` rows are named, not
    /// waited for. A group not finished yet posts nothing.
    async fn group_done_notice(&self, group: i64) {
        let rows = self.store.group_rows(group);
        let over = |r: &Row| [DONE, FAILED, STALE].contains(&r.status.as_str());
        if !rows.iter().all(over) || !rows.iter().any(|r| r.status == DONE) {
            return;
        }
        let failed: Vec<String> = rows
            .iter()
            .filter(|r| r.status != DONE)
            .map(|r| format!("WI #{}", r.work_item_id))
            .collect();
        tracing::info!(parent = group, children = rows.len(), failed = ?failed, "work: group done");
        let text = if failed.is_empty() {
            t!(
                th: format!("✅ WI #{group}: child ทุกใบ Done แล้ว — จบงานนี้"),
                en: format!("✅ WI #{group}: every child is Done — this work is finished")
            )
        } else {
            let names = failed.join(", ");
            t!(
                th: format!("⚠️ WI #{group}: child ที่เหลือ Done แล้ว — ไม่สำเร็จ: {names} (ต้องให้คนดูเอง)"),
                en: format!("⚠️ WI #{group}: the other children are Done — failed: {names} (a human has to look at them)")
            )
        };
        // W13: delete only a thread every child shares, and only when every child is `done` (a
        // failed/stale child keeps its context there); a deleted thread sends the notice to main.
        let first = rows.first().and_then(|r| r.thread_id);
        let shared = first.filter(|t| rows.iter().all(|r| r.thread_id == Some(*t)));
        let ids: Vec<i64> = rows.iter().map(|r| r.work_item_id).collect();
        let deleted = if !failed.is_empty() {
            tracing::info!(
                ids = ?ids,
                thread = ?shared,
                failed = ?failed,
                reason = "group has failed/stale children",
                "work: thread delete skipped"
            );
            false
        } else {
            shared.is_some() && self.delete_done_thread(&ids, shared).await
        };
        let channel = if deleted {
            self.main
        } else {
            rows.iter().find_map(|r| r.thread_id).or(self.main)
        };
        if let Some(channel) = channel {
            self.say(channel, &text).await;
        }
    }

    /// W13 (`delete_thread_on_done`): deletes the thread of Done cards `ids`. Only a real card
    /// thread (Some, not main); a failure warns and leaves the thread. True = deleted. The row's
    /// `thread_id` stays: `Patch` cannot clear a column (it refuses 0).
    /// ponytail: no running-job check (WorkHost has no is_running hook); a Done card runs no
    /// Work turn, but an owner chat job in that thread would lose its thread. Add a hook if it bites.
    async fn delete_done_thread(&self, ids: &[i64], thread: Option<u64>) -> bool {
        // W18 D5: a thread shared by several parents (a batch) goes only once every row
        // holding it is `done`.
        let open: Vec<i64> = thread
            .map(|t| self.store.thread_rows(t))
            .unwrap_or_default() // silent-ok: no thread = no row to wait for; skipped below
            .into_iter()
            .filter(|r| r.status != DONE)
            .map(|r| r.work_item_id)
            .collect();
        let reason = if !self.cfg.delete_thread_on_done {
            Some("key off")
        } else if thread.is_none() {
            Some("no thread")
        } else if thread == self.main {
            Some("main channel")
        } else if !open.is_empty() {
            tracing::info!(ids = ?ids, thread = ?thread, open = ?open, "work: thread still shared by open rows");
            Some("rows sharing the thread are not done")
        } else {
            None
        };
        let target = thread.and_then(Id::<ChannelMarker>::new_checked);
        let (None, Some(target)) = (reason, target) else {
            tracing::info!(
                ids = ?ids,
                thread = ?thread,
                reason = reason.unwrap_or("bad id"),
                "work: thread delete skipped"
            );
            return false;
        };
        match self.queue.out().delete_channel(target).await {
            Ok(()) => {
                tracing::info!(ids = ?ids, thread = target.get(), "work: thread deleted");
                true
            }
            Err(e) => {
                tracing::warn!(
                    ids = ?ids,
                    thread = target.get(),
                    error = %e,
                    next = "thread left in place",
                    "work: thread delete failed"
                );
                false
            }
        }
    }

    async fn comments_of(&self, id: i64) -> Vec<Comment> {
        match self.azdo.comments(id).await {
            Ok(comments) => comments,
            Err(e) => {
                tracing::warn!(id, error = %e, "work: comments unreadable");
                Vec::new()
            }
        }
    }

    /// [`has_details`] for the poll filter: the fields first (already read), the comments only
    /// when every field is empty. A comment read that fails counts as "has details" so the old
    /// path (`details_ready`) decides instead of the card being skipped on a read error.
    async fn has_any_details(&self, item: &WorkItem, parent: Option<&WorkItem>) -> bool {
        if has_details(item, parent, &[], &[]) {
            return true;
        }
        let ids = std::iter::once(item.id).chain(parent.map(|p| p.id));
        for id in ids {
            match self.azdo.comments(id).await {
                Ok(comments) if comments.iter().any(|c| !c.text.trim().is_empty()) => return true,
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(
                        id,
                        card = item.id,
                        error = %e,
                        next = "card goes on to the details check in its run",
                        "work: comments unreadable"
                    );
                    return true;
                }
            }
        }
        false
    }

    async fn auto_groups(
        &self,
        groups: Vec<WorkPlanGroup>,
        force: bool,
        mono: f64,
        handled: &HashSet<i64>,
    ) -> String {
        // D4 (docs/designs/work-now-approval.md): a card on an open `!work now` card, or in a row
        // an approval started, belongs to the owner's path; the automatic loop never runs it.
        let pending_approval = self.store.open_approval_children();
        let total: usize = groups.iter().map(|g| g.mine.len()).sum();
        let mut waiting: Vec<String> = Vec::new();
        // Owner 2026-11-20: a card that has children is a heading; the children are what get the
        // state write and the commit link, and the card's own text is their context.
        let children = group_children(&groups);
        let mut skipped_creator = 0;
        for card in groups.iter().flat_map(|g| g.mine.iter()) {
            match pick(&self.cfg, card, false) {
                Err(Skip::Creator) => skipped_creator += 1,
                Err(_) => {}
                Ok(()) => {
                    let kids = children.get(&card.id).map_or(&[][..], Vec::as_slice);
                    if !kids.is_empty() && kids.iter().all(|c| state_closed(&self.cfg, c)) {
                        tracing::info!(
                            id = card.id,
                            children = kids.len(),
                            "work: card skipped, every child is closed"
                        );
                    }
                }
            }
        }
        // W17 (docs/designs/work-auto-batch.md D1): parents shaped like `!work now` groups. A
        // card of mine with children heads its group when it passes the auto rule (its open
        // children follow it); any other card of mine must pass the rule itself.
        let auto = |c: &WorkItem| pick(&self.cfg, c, false).is_ok();
        let open = |c: &WorkItem| {
            !state_closed(&self.cfg, c)
                && !c
                    .state
                    .trim()
                    .eq_ignore_ascii_case(self.cfg.code_review_state.trim())
        };
        let parents = approval::auto_parent_groups(&groups, &auto, &open, &auto);
        let keys: HashSet<i64> = parents.iter().map(|g| g.parent.id).collect();
        // (parent, its selected children in id order)
        let mut ready: Vec<(WorkItem, Vec<WorkItem>)> = Vec::new();
        let mut any_pending = false;
        let by_id: HashMap<i64, WorkItem> = groups
            .iter()
            .flat_map(|g| {
                g.mine
                    .iter()
                    .chain(g.siblings.iter())
                    .chain(g.children.iter())
                    .chain(g.parent.iter())
            })
            .map(|c| (c.id, c.clone()))
            .collect();
        let mut picked_targets: HashSet<i64> = HashSet::new();
        for g in &parents {
            let mut pending: Vec<WorkItem> = Vec::new();
            let mut kids = g.children.clone();
            kids.sort_by_key(|c| c.id);
            for target in kids {
                if target.id != g.parent.id {
                    tracing::info!(
                        id = g.parent.id,
                        child = target.id,
                        state = %target.state,
                        "work: card delegated to its child"
                    );
                }
                if pending_approval.contains(&target.id) {
                    tracing::info!(
                        id = target.id,
                        reason = "pending owner approval",
                        "work: card skipped"
                    );
                    continue;
                }
                // Automatic rows carry `group_id` too (W17): only a row of an approved
                // `!work now` group is the owner's.
                if self.store.get(target.id).is_some_and(|row| {
                    row.group_id
                        .is_some_and(|group| self.store.approved_for(group).is_some())
                }) {
                    tracing::info!(id = target.id, reason = "owner group", "work: card skipped");
                    continue;
                }
                if !needs_auto(&self.store, &target) {
                    continue;
                }
                if handled.contains(&target.id) {
                    tracing::info!(
                        id = target.id,
                        reason = "a watcher already ran it this poll",
                        "work: card skipped"
                    );
                    continue;
                }
                if !picked_targets.insert(target.id) {
                    tracing::info!(id = target.id, "work: card already picked in this poll");
                    continue;
                }
                // Owner 2026-12-09: a card with nothing written on it or its parent is left
                // alone (no row, no thread) and looked at again on every later poll.
                let parent = target.parent_id.and_then(|pid| by_id.get(&pid));
                if self.cfg.assess_details && !self.has_any_details(&target, parent).await {
                    tracing::info!(
                        id = target.id,
                        parent = parent.map(|p| p.id),
                        reason = "no details yet",
                        "work: card skipped"
                    );
                    continue;
                }
                pending.push(target);
            }
            if pending.is_empty() {
                continue;
            }
            any_pending = true;
            let key = g.parent.id;
            let solo = g.children.len() == 1 && g.children[0].id == key;
            if !force && !solo {
                let ids: Vec<i64> = g.children.iter().map(|c| c.id).collect();
                let (ok, left) = self.settle_ready(key, &ids, mono);
                if !ok {
                    tracing::info!(
                        parent = key,
                        cards = pending.len(),
                        left,
                        "work: group settling"
                    );
                    waiting.push(t!(
                        th: format!("parent #{key}: {} ใบ (รออีก ~{left}s)", pending.len()),
                        en: format!("parent #{key}: {} cards (~{left}s more)", pending.len())
                    ));
                    continue;
                }
            }
            ready.push((g.parent.clone(), pending));
        }
        if skipped_creator > 0 {
            tracing::info!(
                cards = skipped_creator,
                creator = %self.cfg.auto_creator,
                "work: cards skipped, creator filter"
            );
        }
        // D2: the rank turn orders the parents; `max_cards_per_poll` caps the parents.
        if !force && ready.len() >= 2 {
            let heads: Vec<WorkItem> = ready.iter().map(|(p, _)| p.clone()).collect();
            if let Some(order) = self.rank_batch(&heads, None).await {
                let mut sorted = Vec::with_capacity(ready.len());
                for head in order {
                    if let Some(at) = ready.iter().position(|(p, _)| p.id == head.id) {
                        sorted.push(ready.swap_remove(at));
                    }
                }
                sorted.append(&mut ready);
                ready = sorted;
            }
        }
        let take = ready.len().min(self.cfg.max_cards);
        let deferred = ready.len() - take;
        ready.truncate(take);
        {
            let mut watches = self.watches.lock().unwrap_or_else(PoisonError::into_inner);
            if !any_pending {
                watches.clear();
            } else {
                for (p, _) in &ready {
                    watches.remove(&p.id);
                }
                watches.retain(|k, _| keys.contains(k));
            }
        }
        let mut worked = 0;
        if self.cfg.batch_parents && ready.len() >= 2 {
            // W18 D4: one batch (thread, session, branch, merge) for every ready parent.
            let mut picked: Vec<(&WorkItem, Vec<Comment>, Vec<Target>)> = Vec::new();
            for (parent, kids) in &ready {
                let (comments, targets) = self.auto_targets(parent, kids).await;
                picked.push((parent, comments, targets));
            }
            let runs: Vec<Run<'_>> = picked
                .iter()
                .map(|(parent, comments, targets)| Run {
                    head: parent,
                    parent: None,
                    parent_comments: comments,
                    targets: targets.clone(),
                    owner_answer: None,
                    group: Some(GroupEdit::default()),
                    synced: None,
                })
                .collect();
            worked = runs.len();
            self.run_parent_batch(runs, "auto", None).await;
        } else {
            for (parent, kids) in &ready {
                self.work_parent(parent, kids).await;
                worked += 1;
            }
        }
        tracing::info!(
            worked,
            deferred,
            waiting = waiting.len(),
            total,
            "work: poll done"
        );
        if worked == 0 && waiting.is_empty() {
            return t!(
                th: format!("การ์ดที่ assign ให้คุณ {total} ใบ — ไม่มีใบใหม่ที่ต้องทำ"),
                en: format!("{total} cards assigned to you — none new to work on")
            );
        }
        let mut out = t!(
            th: format!("เริ่มทำการ์ด {worked} ใบ"),
            en: format!("Started {worked} new card(s)")
        );
        if deferred > 0 {
            out.push_str(&t!(
                th: format!(" (เหลือ {deferred} ใบไว้รอบถัดไป)"),
                en: format!(" ({deferred} left for the next round)")
            ));
        }
        if !waiting.is_empty() {
            out.push_str(&t!(
                th: format!("\nรอรวบชุดงาน (settle window): {}", waiting.join("; ")),
                en: format!("\nWaiting to batch the work (settle window): {}", waiting.join("; "))
            ));
        }
        out
    }

    /// W17 (docs/designs/work-auto-batch.md D1/D3): one automatic parent run (under the
    /// caller's `poll_lock`): reads the comments, tags every child row with the parent as its
    /// group and runs them through [`Self::run_group`] with no approval.
    async fn work_parent(&self, parent: &WorkItem, kids: &[WorkItem]) {
        let (parent_comments, targets) = self.auto_targets(parent, kids).await;
        self.run_group(
            parent,
            &parent_comments,
            targets,
            None,
            GroupEdit::default(),
            None,
        )
        .await;
    }

    /// The comments of an automatic `parent` and its [`Target`]s: each child's row upserted
    /// (a new one as [`IMPLEMENTING`]) and tagged with the parent as its group.
    async fn auto_targets(
        &self,
        parent: &WorkItem,
        kids: &[WorkItem],
    ) -> (Vec<Comment>, Vec<Target>) {
        let parent_comments = self.comments_of(parent.id).await;
        let mut targets: Vec<Target> = Vec::new();
        for item in kids {
            let comments = if item.id == parent.id {
                parent_comments.clone()
            } else {
                self.comments_of(item.id).await
            };
            let attempts = match self.store.get(item.id) {
                Some(row) => row.attempts,
                None => {
                    self.store.upsert(item, IMPLEMENTING);
                    0
                }
            };
            self.patch(
                item.id,
                &Patch {
                    group_id: Some(parent.id),
                    ..Patch::default()
                },
            );
            targets.push(Target {
                item: item.clone(),
                comments,
                attempts,
            });
        }
        tracing::info!(
            parent = parent.id,
            targets = ?kids.iter().map(|c| c.id).collect::<Vec<_>>(),
            source = "auto",
            "work: auto group picked"
        );
        (parent_comments, targets)
    }

    fn card_url(&self, item: &WorkItem) -> String {
        if !item.web_url.is_empty() {
            return item.web_url.clone();
        }
        format!(
            "{}/{}/_workitems/edit/{}",
            self.cfg.azdo.org_url, self.cfg.azdo.project, item.id
        )
    }

    /// The commit page in the project's Azure Repos; "" without `AZDO_REPO_NAME`.
    fn commit_url(&self, sha: &str) -> String {
        if self.cfg.repo_name.trim().is_empty() {
            return String::new();
        }
        format!(
            "{}/{}/_git/{}/commit/{sha}",
            self.cfg.azdo.org_url,
            azdo::quote(&self.cfg.azdo.project),
            azdo::quote(self.cfg.repo_name.trim())
        )
    }

    /// ROADMAP3 M2: the folder a card thread is bound to and the instruction turn names — the
    /// wrapper repo (`docs_path`) when set, else the code repo. The one resolver for the thread's
    /// pending repo, the status card's `workspace` line and the `<repository>` prompt block's
    /// "shell starts in" note; the bot's own git commands always run in `repo_path`.
    pub fn workspace_path(cfg: &Config) -> &str {
        let docs = cfg.docs_path.trim();
        if docs.is_empty() {
            cfg.repo_path.trim()
        } else {
            docs
        }
    }

    /// ROADMAP3 M2: a card thread opened like the dashboard's `My Computer` button
    /// (`card_job::open_repo_thread`): backend ping, ⏳ embed in the main channel, thread named
    /// `[<title>][<backend>]` on it (`title` = `WI-<id>`, a W18 batch `WI-<P1> +<n-1>`), embed
    /// deleted. None when the ping or Discord refused.
    async fn open_thread(&self, item: &WorkItem, title: &str) -> Option<u64> {
        let Some(main) = self.main.and_then(Id::<ChannelMarker>::new_checked) else {
            tracing::warn!(
                id = item.id,
                reason = "no main channel",
                "work: thread not opened"
            );
            return None;
        };
        let name = crate::thread_naming::format_thread_name(&self.cfg.backend, title, None, None);
        let path = Self::workspace_path(&self.cfg).to_owned();
        let (host, backend) = (self.host.clone(), self.cfg.backend.clone());
        let channel = main.get();
        let ping = async move {
            tokio::task::spawn_blocking(move || host.ping_new_thread(&backend, channel))
                .await
                .unwrap_or_else(|error| format!("❌ ping panicked: {error}"))
        };
        // `anvil:<profile>` labels as its backend, like the thread name's `[Anvil]` box.
        // silent-ok: `split` always yields a first piece; no error to log
        let key = self.cfg.backend.split(':').next().unwrap_or_default();
        let label = crate::thread_naming::label(key);
        let thread =
            crate::card_job::open_repo_thread(self.queue.out(), main, label, &path, &name, ping)
                .await?;
        tracing::info!(id = item.id, thread = thread.get(), workspace = %path, "work: thread opened");
        Some(thread.get())
    }

    /// The thread of this run (opened once, named `title`, stored on every row of `ids`);
    /// None when Discord refused one.
    async fn thread_of(&self, item: &WorkItem, ids: &[i64], title: &str) -> Option<u64> {
        let known = ids
            .iter()
            .find_map(|id| self.store.get(*id).and_then(|r| r.thread_id));
        let thread = match known {
            Some(t) => t,
            None => self.open_thread(item, title).await?,
        };
        for id in ids {
            if self.store.get(*id).and_then(|r| r.thread_id) != Some(thread) {
                self.patch(
                    *id,
                    &Patch {
                        thread_id: Some(thread),
                        ..Patch::default()
                    },
                );
            }
        }
        self.host
            .bind_thread(thread, &self.cfg.backend, Self::workspace_path(&self.cfg));
        if let Err(e) = self.host.prepare_session(thread) {
            tracing::warn!(id = item.id, thread, error = %e, "work: session dir not prepared");
        }
        if known.is_none() {
            self.host.ensure_settings_row(thread).await;
            // ROADMAP3 M2: turn 0 = the exact `My Computer` instruction turn (UI language, the one
            // `t!` prompt), so the model reads the workspace's rules before the triage prompt. A
            // failed turn is not fatal: `<project_docs>` still names the read-only docs.
            let prompt = crate::dispatch::repo_instruction_prompt(Self::workspace_path(&self.cfg));
            match self
                .turn_posted(prompt, thread, self.cfg.rank_timeout)
                .await
            {
                Some((reply, posted)) if !crate::kill_job::is_error_result(&reply) => {
                    if !posted {
                        self.say(thread, reply.trim()).await;
                    }
                }
                _ => {
                    tracing::warn!(id = item.id, thread, "work: workspace turn failed");
                }
            }
        }
        Some(thread)
    }

    /// Whether the card says enough to change code; parks it as [`WAITING_DETAILS`] otherwise
    /// (owner 2026-11-20). A card with nothing written yet never costs a turn.
    async fn details_ready(
        &self,
        item: &WorkItem,
        parent: Option<&WorkItem>,
        comments: &[Comment],
        parent_comments: &[Comment],
        thread: u64,
    ) -> bool {
        if !self.cfg.assess_details {
            return true;
        }
        let id = item.id;
        if !has_details(item, parent, comments, parent_comments) {
            tracing::info!(id, reason = "empty card", "work: card waiting for details");
            self.park_details(
                id,
                thread,
                t!(
                    th: "การ์ดยังไม่มีรายละเอียดหรือ comment เลย (อาจกำลังเขียนอยู่)",
                    en: "the card has no description and no comment yet (it may still be written)"
                ),
                comments,
            )
            .await;
            return false;
        }
        let prompt = prompt::assess_prompt(item, parent, comments, parent_comments, &[]);
        // silent-ok: a timed-out or failed triage turn must not stall the card forever, so the
        // loop implements it anyway (the old behaviour).
        let Some(reply) = self.turn(prompt, thread, self.cfg.rank_timeout).await else {
            tracing::warn!(id, "work: detail assessment timed out, implementing anyway");
            return true;
        };
        if crate::kill_job::is_error_result(&reply)
            || reply.starts_with(crate::auth_alert::AUTH_MARK)
        {
            tracing::warn!(id, "work: detail assessment errored, implementing anyway");
            return true;
        }
        let (ready, reason) = prompt::parse_assess(&reply);
        if ready {
            tracing::info!(id, "work: card details ready");
            return true;
        }
        tracing::info!(id, %reason, "work: card waiting for details");
        self.park_details(id, thread, &reason, comments).await;
        false
    }

    /// W17 (docs/designs/work-auto-batch.md D3): one assessment turn over an automatic group's
    /// parent and all its targets. `NOT_READY` parks every target as [`WAITING_DETAILS`] with
    /// the reason; a failed or timed-out turn implements anyway (as [`Self::details_ready`]).
    /// The empty-card skip already ran per child in the poll.
    async fn group_details_ready(
        &self,
        parent: &WorkItem,
        parent_comments: &[Comment],
        targets: &[Target],
        thread: u64,
    ) -> bool {
        if !self.cfg.assess_details {
            return true;
        }
        let id = parent.id;
        let ids: Vec<i64> = targets.iter().map(|t| t.item.id).collect();
        let children: Vec<(WorkItem, Vec<Comment>)> = targets
            .iter()
            .filter(|t| t.item.id != id)
            .map(|t| (t.item.clone(), t.comments.clone()))
            .collect();
        let prompt = prompt::assess_prompt(parent, None, parent_comments, &[], &children);
        // silent-ok: a timed-out or failed triage turn must not stall the parent forever, so the
        // loop implements it anyway (the single-card behaviour).
        let Some(reply) = self.turn(prompt, thread, self.cfg.rank_timeout).await else {
            tracing::warn!(parent = id, targets = ?ids, source = "auto", next = "implementing anyway", "work: detail assessment timed out");
            return true;
        };
        if crate::kill_job::is_error_result(&reply) {
            tracing::warn!(parent = id, targets = ?ids, source = "auto", next = "implementing anyway", "work: detail assessment errored");
            return true;
        }
        let (ready, reason) = prompt::parse_assess(&reply);
        if ready {
            tracing::info!(parent = id, targets = ?ids, source = "auto", "work: card details ready");
            return true;
        }
        tracing::info!(parent = id, targets = ?ids, source = "auto", %reason, "work: card waiting for details");
        for t in targets {
            self.park_details(t.item.id, thread, &reason, &t.comments)
                .await;
        }
        false
    }

    /// Posts why the card waits and parks it; the poll looks again when a new comment lands.
    async fn park_details(&self, id: i64, thread: u64, reason: &str, comments: &[Comment]) {
        self.say(
            thread,
            &t!(
                th: format!("⏳ WI #{id} ยังไม่เริ่มแก้โค้ด — {reason}\nเติมรายละเอียดใน Azure DevOps แล้วระบบจะเริ่มเองในรอบถัดไป"),
                en: format!("⏳ WI #{id} not started yet — {reason}\nAdd the details in Azure DevOps and the loop picks the card up again")
            ),
        )
        .await;
        self.patch(
            id,
            &Patch {
                status: Some(WAITING_DETAILS.into()),
                note: Some(reason.chars().take(NOTE_MAX_CHARS).collect()),
                last_comment_id: Some(newest_comment_id(comments)),
                ..Patch::default()
            },
        );
    }

    /// The turn stopped with a `SAENGHARNESS_GATE` line: the partial work is dropped (the answer may
    /// change the approach) and every target row waits for the owner's reply in its thread with
    /// the same note.
    async fn park_for_answer(&self, ids: &[i64], thread: u64, gate: &serde_json::Value) {
        let question = gate
            .get("question")
            .and_then(|v| v.as_str())
            .unwrap_or_default(); // silent-ok: `parse_gate` only returns a gate that has a question
        let options: Vec<String> = gate
            .get("options")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|o| o.as_str())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(); // silent-ok: a gate with no options is a plain question
        let resume = gate
            .get("resume_when")
            .and_then(|v| v.as_str())
            .unwrap_or_default(); // silent-ok: resume_when is optional in the gate JSON
        let mut text = t!(
            th: format!("🙋 ต้องรอคำตอบจากเจ้าของก่อนไปต่อ\n\n**{question}**"),
            en: format!("🙋 Waiting for the owner's answer before going on\n\n**{question}**")
        );
        for (i, option) in options.iter().enumerate() {
            text.push_str(&format!("\n{}. {option}", i + 1));
        }
        if !resume.is_empty() {
            text.push_str(&format!("\n-# {resume}"));
        }
        text.push_str(t!(
            th: "\n\nตอบใน thread นี้ได้เลย — ระบบจะเริ่มแก้โค้ดต่อทันที",
            en: "\n\nReply in this thread — the loop resumes the code edit right away"
        ));
        let msg = self.say(thread, &text).await.unwrap_or_default(); // silent-ok: Out already logs a failed send
        tracing::info!(ids = ?ids, msg, "work: card waiting for the owner's answer");
        let note = serde_json::json!({
            "question": question,
            "options": options,
            "resume_when": resume,
            "msg": msg,
        });
        for id in ids {
            self.patch(
                *id,
                &Patch {
                    status: Some(WAITING_ANSWER.into()),
                    note: Some(note.to_string()),
                    ..Patch::default()
                },
            );
        }
    }

    /// D4 of docs/designs/llm-auth-expired.md: the turn's provider rejected its key. The rows wait
    /// as [`WAITING_KEY`] (note = provider); branch and session stay for the resume.
    /// The branch is left as it is (the resume cuts the next free name from the base).
    async fn park_for_key(&self, ids: &[i64], thread: u64, reply: &str, posted: bool) {
        let provider = crate::auth_alert::provider_of(reply).unwrap_or(""); // silent-ok: no provider = the resume retries on every poll
        tracing::warn!(ids = ?ids, provider, next = format!("!key {provider}"), "work: card waiting for a key");
        if !posted {
            self.say(thread, reply).await;
        }
        for id in ids {
            self.patch(*id, &Patch::status(WAITING_KEY, provider));
        }
    }

    /// Continues every [`approval::PAUSED`] sprint batch whose waiting card has been resumed
    /// (`watch_waits` ran it): clean = the next open card starts; a card that failed or parked
    /// again stops the batch; still `waiting_key` = stays paused. Called after each poll.
    pub async fn resume_paused(self: &Arc<Self>) {
        for batch in self.store.batches_with_status(approval::PAUSED) {
            let rows: Vec<Row> = batch
                .current_approval
                .and_then(|a| self.store.approval(a))
                .into_iter()
                .flat_map(|a| a.child_ids)
                .filter_map(|c| self.store.get(c))
                .filter(|r| r.status != DONE)
                .collect();
            let id = batch.id;
            let (to, reason, go) = match batch_outcome(&rows) {
                BatchOutcome::Key(_) => continue,
                BatchOutcome::Clean => (approval::RUNNING, None, true),
                BatchOutcome::Failed(r) | BatchOutcome::Parked(r) => {
                    (approval::STOPPED, Some(r), false)
                }
            };
            let stored = self
                .store
                .batch_cas(id, approval::PAUSED, to, reason.as_deref());
            tracing::info!(batch = id, to, stored, reason = ?reason, "work: paused batch left the key wait");
            self.repaint_batch(id).await;
            if stored && go {
                let me = self.clone();
                self.spawn(async move { me.run_batch(id).await });
            }
        }
    }

    /// The newest non-bot message after `after` in `thread`, cut at [`ANSWER_MAX_CHARS`].
    async fn owner_reply(&self, thread: u64, after: u64) -> Option<String> {
        let after = Id::<twilight_model::id::marker::MessageMarker>::new_checked(after)?;
        let messages = self
            .queue
            .out()
            .messages_after(Id::new(thread), after, 100)
            .await
            .ok()?; // silent-ok: a read failure just retries next poll
        let mut picked: Option<(u64, String)> = None;
        for message in messages {
            if message.author.bot || message.content.trim().is_empty() {
                continue;
            }
            let id = message.id.get();
            if picked.as_ref().is_none_or(|(seen, _)| id < *seen) {
                picked = Some((id, message.content.trim().to_owned()));
            }
        }
        picked.map(|(_, text)| text.chars().take(ANSWER_MAX_CHARS).collect())
    }

    /// Parked cards (owner 2026-11-20): a `WAITING_DETAILS` card retries once a new comment lands,
    /// a `WAITING_ANSWER` card resumes with the owner's reply. Returns the ids picked up.
    async fn watch_waits(&self) -> HashSet<i64> {
        let mut picked = HashSet::new();
        // G6: a parked group reads its thread once and resumes all its targets in one run.
        let mut replies: HashMap<i64, Option<String>> = HashMap::new();
        let mut resumes: Vec<(i64, Option<String>, Vec<Target>)> = Vec::new();
        let mut closed: Vec<i64> = Vec::new();
        for row in self
            .store
            .rows_with_status(WAITING_DETAILS)
            .into_iter()
            .chain(self.store.rows_with_status(WAITING_ANSWER))
            .chain(self.store.rows_with_status(WAITING_KEY))
        {
            let id = row.work_item_id;
            let answer = if row.status == WAITING_KEY {
                // A restart loses the alert flag: then the card retries once per poll.
                let provider = row.note.as_deref().unwrap_or_default(); // silent-ok: no provider = retry
                if !crate::auth_alert::global().is_clear(provider) {
                    continue;
                }
                tracing::info!(id, provider, "work: key saved, resuming card");
                None
            } else if row.status == WAITING_ANSWER {
                let (Some(thread), Some(note)) = (row.thread_id, row.note.clone()) else {
                    continue;
                };
                let Ok(gate) = serde_json::from_str::<serde_json::Value>(&note) else {
                    continue;
                };
                let after = gate.get("msg").and_then(|v| v.as_u64()).unwrap_or_default(); // silent-ok: 0 reads the whole thread
                let reply = match row.group_id {
                    Some(group) => match replies.get(&group) {
                        Some(seen) => seen.clone(),
                        None => {
                            let read = self.owner_reply(thread, after).await;
                            replies.insert(group, read.clone());
                            read
                        }
                    },
                    None => self.owner_reply(thread, after).await,
                };
                match reply {
                    Some(text) => Some(text),
                    None => continue,
                }
            } else {
                let comments = self.comments_of(id).await;
                if newest_comment_id(&comments) <= row.last_comment_id {
                    continue;
                }
                None
            };
            let item = match self.azdo.fetch_by_ids(&[id]).await {
                Ok(items) if !items.is_empty() => items.into_iter().next().unwrap_or_default(), // silent-ok: non-empty checked by the guard
                Ok(_) => continue,
                Err(e) => {
                    tracing::warn!(id, error = %e, "work: parked card skipped");
                    continue;
                }
            };
            // No creator check (ROADMAP §1 P2, 2026-11-22): a parked row exists only for a card
            // the bot started, and `!work now` starts cards whoever wrote them.
            if state_closed(&self.cfg, &item) {
                if row.group_id.is_some() {
                    // A group child Done meanwhile: close its row (no AzDO write); the group
                    // resumes only the rest.
                    tracing::info!(id, state = %item.state, group = ?row.group_id, "work: parked group child done");
                    self.patch(id, &Patch::status(DONE, ""));
                    if let Some(group) = row.group_id
                        && !closed.contains(&group)
                    {
                        closed.push(group);
                    }
                    continue;
                }
                tracing::info!(id, state = %item.state, "work: parked card closed, left alone");
                continue;
            }
            picked.insert(id);
            tracing::info!(id, answer = answer.is_some(), group = ?row.group_id, "work: parked card resumed");
            if let Some(group) = row.group_id {
                let target = Target {
                    comments: self.comments_of(id).await,
                    item,
                    attempts: row.attempts,
                };
                match resumes.iter_mut().find(|(g, _, _)| *g == group) {
                    Some((_, _, list)) => list.push(target),
                    None => resumes.push((group, answer, vec![target])),
                }
                continue;
            }
            let parent = match item.parent_id {
                Some(pid) => match self.azdo.fetch_by_ids(&[pid]).await {
                    Ok(items) => items.into_iter().next(),
                    Err(e) => {
                        tracing::warn!(id, parent = pid, error = %e, "work: parent read failed");
                        None
                    }
                },
                None => None,
            };
            let comments = self.comments_of(id).await;
            let parent_comments = match parent.as_ref() {
                Some(p) => self.comments_of(p.id).await,
                None => Vec::new(),
            };
            self.run_card(
                &item,
                parent.as_ref(),
                &comments,
                &parent_comments,
                row.attempts,
                answer,
            )
            .await;
        }
        // WN.W2.2: a parked group whose every child turned Done gets the same one notice as the
        // review watch; a group with a child left to resume is not finished and posts nothing.
        for group in closed {
            self.group_done_notice(group).await;
        }
        for (group, answer, targets) in resumes {
            self.rerun_group(group, targets, answer).await;
        }
        picked
    }

    /// The whole loop for one card: In Progress → implement → commit → push → merge → link →
    /// Code Review ([`Run`] with one target and no group).
    async fn run_card(
        &self,
        item: &WorkItem,
        parent: Option<&WorkItem>,
        comments: &[Comment],
        parent_comments: &[Comment],
        attempts: i64,
        owner_answer: Option<String>,
    ) {
        self.run(Run {
            head: item,
            parent,
            parent_comments,
            targets: vec![Target {
                item: item.clone(),
                comments: comments.to_vec(),
                attempts,
            }],
            owner_answer,
            group: None,
            synced: None,
        })
        .await;
    }

    /// ROADMAP3 M4, step 0: the workspace's repos are brought up to date before the thread
    /// opens (the wrapper's docs and the code repo's base must be current for the turns).
    /// Blocking git off the runtime; a repo that cannot be pulled is reported, never fixed.
    async fn sync_workspace(&self, id: i64) -> Vec<git::SyncReport> {
        if !self.cfg.sync_wrapper_repos {
            return Vec::new();
        }
        let (root, repo) = (
            Self::workspace_path(&self.cfg).to_owned(),
            self.cfg.repo_path.clone(),
        );
        let reports = tokio::task::spawn_blocking(move || git::sync_workspace(&root, &repo))
            .await
            .unwrap_or_else(|error| {
                tracing::error!(id, %error, "work: workspace sync panicked");
                Vec::new()
            });
        tracing::info!(
            id,
            dirs = reports.len(),
            pulled = reports.iter().filter(|r| r.pulled).count(),
            "work: workspace synced"
        );
        reports
    }

    /// W2 (docs/designs/work-now-approval.md G4): one run for an approved `!work now` group —
    /// one thread `WI-<P>`, one turn, one branch, one commit; every AzDO write goes to `targets`
    /// (the not-Done children), never to `parent` unless it is the only target (G1 c).
    async fn run_group(
        &self,
        parent: &WorkItem,
        parent_comments: &[Comment],
        targets: Vec<Target>,
        owner_answer: Option<String>,
        edit: GroupEdit,
        synced: Option<Vec<git::SyncReport>>,
    ) {
        self.run(Run {
            head: parent,
            parent: None,
            parent_comments,
            targets,
            owner_answer,
            group: Some(edit),
            synced,
        })
        .await;
    }

    /// The scope a run's prompt and thread lines name: the head card's [`scope_for`], or for a
    /// group the [`scope_union`] of the parent and every target (same as the prompts compute).
    fn run_scope(&self, run: &Run<'_>) -> Vec<String> {
        if run.group.is_none() {
            return scope_for(&self.cfg, run.head);
        }
        let items: Vec<&WorkItem> = std::iter::once(run.head)
            .chain(run.targets.iter().map(|t| &t.item))
            .collect();
        scope_union(&self.cfg, &items)
    }

    /// Every target row `failed` with the same note (a step that ran for all of them failed).
    fn fail_all(&self, ids: &[i64], note: &str) {
        for id in ids {
            self.fail(*id, note);
        }
    }

    /// The thread head of a run: what the card or group is and what starts now (D7: ids,
    /// titles, states and the owner's own edit only; the AzDO text rides in the file).
    fn head_text(&self, run: &Run<'_>, title: &str, round: i64) -> String {
        let head = run.head;
        let id = head.id;
        let scope = scope_text(&self.run_scope(run));
        let Some(edit) = run.group.as_ref() else {
            let mut text = t!(
                th: format!(
                    "### 📋 Azure DevOps {} #{id}\n**{}** — สถานะ `{}`\n{}",
                    head.work_item_type,
                    head.title,
                    head.state,
                    self.card_url(head)
                ),
                en: format!(
                    "### 📋 Azure DevOps {} #{id}\n**{}** — status `{}`\n{}",
                    head.work_item_type,
                    head.title,
                    head.state,
                    self.card_url(head)
                )
            );
            text.push_str(&format!(
                "\n\n{}",
                if round > 0 {
                    t!(
                        th: format!("🔁 แก้รอบที่ {round} (การ์ดกลับมาเป็น Impediment)"),
                        en: format!("🔁 Round {round} (the card came back as Impediment)")
                    )
                } else {
                    t!(
                        th: format!("เริ่มงานอัตโนมัติ: ตั้งสถานะเป็น `{}` แล้วแก้โค้ดใน {scope}", self.cfg.in_progress_state),
                        en: format!("Starting automatically: state → `{}`, editing the code in {scope}", self.cfg.in_progress_state)
                    )
                }
            ));
            return text;
        };
        let mut text = format!(
            "### 📋 WI #{id} {title}\n{} · `{}` · {}",
            head.work_item_type,
            head.state,
            self.card_url(head)
        );
        for t in &run.targets {
            text.push_str(&format!(
                "\n• WI #{} {} · `{}`",
                t.item.id,
                common::text::clip_fit(t.item.title.trim(), 120),
                t.item.state
            ));
        }
        if let Some(edited) = edit.title.as_deref().filter(|t| !t.is_empty()) {
            text.push_str(&t!(
                th: format!("\n✏️ ชื่อที่แก้: **{edited}**"),
                en: format!("\n✏️ Edited title: **{edited}**")
            ));
        }
        if let Some(note) = edit.instructions.as_deref().filter(|t| !t.is_empty()) {
            let shown = common::text::clip_fit(note, 300);
            text.push_str(&t!(
                th: format!("\n📝 คำสั่งเพิ่ม: {shown}"),
                en: format!("\n📝 Instructions: {shown}")
            ));
        }
        let n = run.targets.len();
        text.push_str(&format!(
            "\n\n{}",
            if round > 0 {
                t!(
                    th: format!("🔁 แก้รอบที่ {round} (child {n} ใบกลับมาเป็น Impediment)"),
                    en: format!("🔁 Round {round} ({n} child card(s) came back as Impediment)")
                )
            } else if edit.approval == 0 {
                t!(
                    th: format!("เริ่มงานอัตโนมัติ: ตั้ง child {n} ใบเป็น `{}` แล้วแก้โค้ดใน {scope} ในครั้งเดียว — parent ไม่ถูกแตะ", self.cfg.in_progress_state),
                    en: format!("Starting automatically: {n} child card(s) → `{}`, one code change in {scope} — the parent is never written", self.cfg.in_progress_state)
                )
            } else {
                t!(
                    th: format!("เริ่มงานที่อนุมัติ: ตั้ง child {n} ใบเป็น `{}` แล้วแก้โค้ดใน {scope} ในครั้งเดียว — parent ไม่ถูกแตะ", self.cfg.in_progress_state),
                    en: format!("Approved run: {n} child card(s) → `{}`, one code change in {scope} — the parent is never written", self.cfg.in_progress_state)
                )
            }
        ));
        text
    }

    /// The shared step loop of [`Self::run_card`] and [`Self::run_group`]: sync, thread +
    /// turn 0, head, In Progress on every target, clean tree, branch, implementation turn (gate
    /// / auto-answer), commit + hook fix rounds, push, merge, link + Code Review per target.
    async fn run(&self, mut run: Run<'_>) {
        let head = run.head;
        let id = head.id;
        let ids: Vec<i64> = run.targets.iter().map(|t| t.item.id).collect();
        let round = run.targets.iter().map(|t| t.attempts).max().unwrap_or(0);
        let owner_answer = run.owner_answer.clone();
        match run.group.as_ref() {
            None => tracing::info!(
                id,
                rev = head.rev,
                attempts = round,
                resumed = owner_answer.is_some(),
                "work: card start"
            ),
            Some(g) => tracing::info!(
                approval = g.approval,
                source = if g.approval == 0 { "auto" } else { "approval" },
                parent = id,
                targets = ?ids,
                round,
                resumed = owner_answer.is_some(),
                "work: group start"
            ),
        }
        let title = run.title();
        let since = wrapper::now_nanos();
        // D4: a card parked for a key continues on its own branch (read before the rows restart).
        let key_branch = run.targets.iter().find_map(|t| {
            self.store
                .get(t.item.id)
                .filter(|r| r.status == WAITING_KEY)
                .and_then(|r| r.branch_name)
        });
        // G4: an approved group synced before its rows were restarted; every other run syncs here.
        let sync = match run.synced.take() {
            Some(reports) => reports,
            None => self.sync_workspace(id).await,
        };
        // The rows must exist before the thread is opened: `thread_of` patches the thread id.
        for t in &run.targets {
            self.store.upsert(&t.item, IMPLEMENTING);
        }
        let Some(thread) = self.thread_of(head, &ids, &format!("WI-{id}")).await else {
            return self.fail_all(&ids, "could not open a Discord thread");
        };
        if !sync.is_empty() {
            let cells: Vec<String> = sync.iter().map(git::SyncReport::cell).collect();
            self.say(thread, &format!("🔄 sync: {}", cells.join(" · ")))
                .await;
        }
        if !self.open_parent(&run, thread, &title).await {
            return;
        }
        let resumed = match key_branch {
            Some(name) => self.resume_branch(&name, thread, &ids).await,
            None => None,
        };
        let branch_name = match resumed {
            Some(name) => name,
            None => {
                let Some(name) = self.cut_branch(head, &title, thread, &ids).await else {
                    return;
                };
                name
            }
        };
        let Step::Committed { sha, stat, full } = self
            .implement(&run, thread, &branch_name, &title, None)
            .await
        else {
            return;
        };
        let mention = mention_line(&run.mention_ids());
        let Some(merge_full) = self
            .push_and_merge(id, thread, &ids, &branch_name, &mention)
            .await
        else {
            return;
        };
        self.report_run(
            &run,
            thread,
            &branch_name,
            &sha,
            &stat,
            full,
            &merge_full,
            since,
        )
        .await;
    }

    /// W18 (docs/designs/work-auto-batch.md D4): one poll's automatic parents (rank order) in one
    /// thread `WI-<P1> +<n-1>`, one session and one branch: per parent triage, In Progress, one
    /// turn and a local commit ([`Self::implement`]); a parent without a commit has its edits
    /// dropped ([`git::discard_uncommitted`]) and its rows stay failed / parked. Then one
    /// sync-docs commit, one merge with every committed parent's mention line, one push, and
    /// [`Self::land`] per committed parent with the one tip sha and merge sha.
    /// `source` (`auto` | `sprint`) only names the caller in logs. `stop` is polled before each
    /// parent starts (the sprint batch's ⏹): true = this and later parents are not started, the
    /// committed ones still merge. Returns the parent ids that were never started.
    async fn run_parent_batch(
        &self,
        runs: Vec<Run<'_>>,
        source: &str,
        stop: Option<&(dyn Fn() -> bool + Sync)>,
    ) -> Vec<i64> {
        let Some(first) = runs.first() else {
            return Vec::new();
        };
        let head = first.head;
        let p1 = head.id;
        let parents: Vec<i64> = runs.iter().map(|r| r.head.id).collect();
        let all: Vec<i64> = runs.iter().flat_map(Run::ids).collect();
        tracing::info!(parents = ?parents, targets = ?all, source, "work: parent batch start");
        let since = wrapper::now_nanos();
        let sync = self.sync_workspace(p1).await;
        for run in &runs {
            for t in &run.targets {
                self.store.upsert(&t.item, IMPLEMENTING);
            }
        }
        let name = format!("WI-{p1} +{}", runs.len() - 1);
        let Some(thread) = self.thread_of(head, &all, &name).await else {
            self.fail_all(&all, "could not open a Discord thread");
            return Vec::new();
        };
        if !sync.is_empty() {
            let cells: Vec<String> = sync.iter().map(git::SyncReport::cell).collect();
            self.say(thread, &format!("🔄 sync: {}", cells.join(" · ")))
                .await;
        }
        let Some(branch_name) = self.cut_branch(head, &first.title(), thread, &all).await else {
            return Vec::new();
        };
        let repo = self.cfg.repo_path.clone();
        // (run index, commit sha) of every parent committed on the branch, in order.
        let mut committed: Vec<(usize, String)> = Vec::new();
        let mut dropped: Vec<i64> = Vec::new();
        let mut unstarted: Vec<i64> = Vec::new();
        for (k, run) in runs.iter().enumerate() {
            let pid = run.head.id;
            if stop.is_some_and(|s| s()) {
                unstarted = runs[k..].iter().map(|r| r.head.id).collect();
                tracing::info!(parent = pid, k = k + 1, n = runs.len(), unstarted = ?unstarted, "work: parent batch stopped by owner");
                break;
            }
            let title = run.title();
            tracing::info!(parent = pid, k = k + 1, n = runs.len(), branch = %branch_name, "work: parent batch parent");
            let earlier: Vec<i64> = committed.iter().map(|(i, _)| runs[*i].head.id).collect();
            let step = if self.open_parent(run, thread, &title).await {
                self.implement(run, thread, &branch_name, &title, Some(&earlier))
                    .await
            } else {
                Step::Dropped
            };
            match step {
                Step::Committed { sha, full, .. } => {
                    self.post_diff(thread, pid, full).await;
                    committed.push((k, sha));
                }
                Step::Dropped => {
                    dropped.push(pid);
                    // D4: a later parent would hit the same rejected key; it stays open.
                    let keyed = run
                        .ids()
                        .iter()
                        .any(|i| self.store.get(*i).is_some_and(|r| r.status == WAITING_KEY));
                    if keyed {
                        unstarted = runs[k + 1..].iter().map(|r| r.head.id).collect();
                        tracing::info!(parent = pid, unstarted = ?unstarted, "work: parent batch stopped, waiting for a key");
                    }
                    let (r, b) = (repo.clone(), branch_name.clone());
                    let reset =
                        tokio::task::spawn_blocking(move || git::discard_uncommitted(&r, &b))
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()));
                    tracing::info!(parent = pid, branch = %branch_name, "work: parent batch dropped");
                    if let Err(e) = reset {
                        // The tree may still hold this parent's edits: no later parent may build
                        // on it; the committed ones still merge.
                        let rest: Vec<i64> = runs[k + 1..].iter().flat_map(Run::ids).collect();
                        tracing::error!(parent = pid, branch = %branch_name, error = %e, rest = ?rest, next = "later parents failed, committed parents still merge", "work: parent batch reset failed");
                        self.fail_all(&rest, &format!("batch reset: {e}"));
                        dropped.extend(runs[k + 1..].iter().map(|r| r.head.id));
                        break;
                    }
                    if keyed {
                        break;
                    }
                }
            }
        }
        let Some((_, last_sha)) = committed.last().cloned() else {
            let (r, base, b) = (
                repo.clone(),
                self.cfg.base_branch.clone(),
                branch_name.clone(),
            );
            let cleaned = tokio::task::spawn_blocking(move || git::discard_to(&r, &base, &b))
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            if let Err(e) = cleaned {
                tracing::warn!(parent = p1, branch = %branch_name, error = %e, next = "next run's clean-tree check reports it", "work: parent batch cleanup failed");
            }
            tracing::info!(parents = ?parents, branch = %branch_name, "work: parent batch done, nothing committed");
            self.say(
                thread,
                &t!(
                    th: format!("⚠️ ไม่มี parent ไหนในชุดนี้ได้ commit — ไม่ merge ไม่ push (branch `{branch_name}` ถูกลบ)"),
                    en: format!("⚠️ No parent of this batch was committed — no merge, no push (branch `{branch_name}` deleted)")
                ),
            )
            .await;
            return unstarted;
        };
        let done: Vec<&Run<'_>> = committed.iter().map(|(i, _)| &runs[*i]).collect();
        let ids: Vec<i64> = done.iter().flat_map(|r| r.ids()).collect();
        let tip = if self.cfg.sync_docs_turn {
            self.batch_docs_commit(p1, thread, &branch_name, &done)
                .await
                .unwrap_or(last_sha)
        } else {
            last_sha
        };
        let trailer = done
            .iter()
            .map(|r| mention_line(&r.mention_ids()))
            .collect::<Vec<_>>()
            .join(" ");
        let Some(merge_full) = self
            .push_and_merge(p1, thread, &ids, &branch_name, &trailer)
            .await
        else {
            return unstarted;
        };
        let mut moved: Vec<i64> = Vec::new();
        for run in &done {
            moved.extend(self.land(run, thread, &tip, &merge_full).await);
        }
        self.commit_wrapper(&done, thread, since, &merge_full).await;
        let merge_sha: String = merge_full.chars().take(7).collect();
        let names = |list: &[i64]| -> String {
            list.iter()
                .map(|c| format!("WI #{c}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let merged = names(&done.iter().map(|r| r.head.id).collect::<Vec<_>>());
        let (base, link) = (&self.cfg.base_branch, self.commit_url(&tip));
        let mut text = if self.cfg.deploy_pipeline_id > 0 {
            let stage = &self.cfg.deploy_stage;
            t!(
                th: format!("### 🚀 merge เข้า `{base}` แล้ว — รอ CI stage \"{stage}\" ก่อนส่งรีวิว — {merged}\nbranch `{branch_name}` (`{tip}`) → merge `{merge_sha}` · link commit: {link}"),
                en: format!("### 🚀 Merged into `{base}` — waiting for CI stage \"{stage}\" before review — {merged}\nbranch `{branch_name}` (`{tip}`) → merge `{merge_sha}` · commit link: {link}")
            )
        } else {
            let list = names(&moved);
            t!(
                th: format!("### 🔍 ส่งรีวิวแล้ว — {merged}\nbranch `{branch_name}` (`{tip}`) → merge เข้า `{base}` (`{merge_sha}`) · link commit: {link}\nchild ที่ส่งรีวิวแล้ว: {list}"),
                en: format!("### 🔍 Sent for review — {merged}\nbranch `{branch_name}` (`{tip}`) → merged into `{base}` (`{merge_sha}`) · commit link: {link}\nChildren sent for review: {list}")
            )
        };
        if !dropped.is_empty() {
            let list = names(&dropped);
            text.push_str(&t!(
                th: format!("\n⚠️ parent ที่ไม่ได้ merge (ทิ้งของที่แก้แล้ว): {list}"),
                en: format!("\n⚠️ Parents not merged (their edits dropped): {list}")
            ));
        }
        self.say(thread, &text).await;
        if self.cfg.deploy_pipeline_id <= 0 {
            self.say_not_reviewed(thread, &ids, &moved).await;
        }
        tracing::info!(parents = ?parents, merged = ?done.iter().map(|r| r.head.id).collect::<Vec<_>>(), dropped = ?dropped, sha = %tip, merge = %merge_full, branch = %branch_name, "work: parent batch done");
        unstarted
    }

    /// The batch's one sync-docs turn after its last parent, committed as `docs: sync docs (WI
    /// #P1, #P2, ...)`. The new short sha; None = no docs commit (turn changed nothing, diff
    /// unreadable or the commit failed: the edits are dropped, the merge goes on).
    async fn batch_docs_commit(
        &self,
        p1: i64,
        thread: u64,
        branch_name: &str,
        done: &[&Run<'_>],
    ) -> Option<String> {
        self.sync_docs_turn(p1, thread, branch_name).await;
        let repo = self.cfg.repo_path.clone();
        let r = repo.clone();
        let diff = tokio::task::spawn_blocking(move || git::diff_report(&r))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        match diff {
            Ok((_, full)) if full.trim().is_empty() => {
                tracing::info!(parent = p1, branch = %branch_name, files_after = 0, "work: sync-docs turn done");
                return None;
            }
            Ok((_, full)) => {
                tracing::info!(parent = p1, branch = %branch_name, files_after = diff_files(&full), "work: sync-docs turn done");
            }
            Err(e) => {
                tracing::warn!(parent = p1, branch = %branch_name, error = %e, next = "docs commit still tried", "work: diff unreadable after sync-docs");
            }
        }
        let parents: Vec<String> = done.iter().map(|r| format!("#{}", r.head.id)).collect();
        let subject = format!("docs: sync docs (WI {})", parents.join(", "));
        let mention = done
            .iter()
            .map(|r| mention_line(&r.mention_ids()))
            .collect::<Vec<_>>()
            .join(" ");
        let body = format!(
            "{mention}\nbranch {branch_name} · backend {}",
            self.cfg.backend
        );
        match self.commit_with_hooks(p1, thread, &subject, &body).await {
            Ok(sha) => {
                tracing::info!(parent = p1, branch = %branch_name, sha = %sha, "work: committed");
                Some(sha)
            }
            Err(e) => {
                tracing::error!(parent = p1, branch = %branch_name, error = %e, next = "docs edits dropped, merge continues", "work: docs commit failed");
                self.say(
                    thread,
                    &t!(
                        th: format!("⚠️ commit docs ไม่สำเร็จ — ทิ้ง docs แล้ว merge ต่อ: {e}"),
                        en: format!("⚠️ The docs commit failed — dropping the docs, merging anyway: {e}")
                    ),
                )
                .await;
                let b = branch_name.to_owned();
                let reset =
                    tokio::task::spawn_blocking(move || git::discard_uncommitted(&repo, &b))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                if let Err(e) = reset {
                    tracing::error!(parent = p1, branch = %branch_name, error = %e, next = "merge continues; next run's clean-tree check reports the tree", "work: parent batch reset failed");
                }
                None
            }
        }
    }

    /// One parent's (or card's) opening steps of [`Self::run`] and [`Self::run_parent_batch`]:
    /// triage, the thread head with the details file, In Progress on every target. False = the
    /// rows are parked or failed already (no code turn).
    async fn open_parent(&self, run: &Run<'_>, thread: u64, title: &str) -> bool {
        let head = run.head;
        let id = head.id;
        let ids = run.ids();
        let round = run.round();
        // Owner 2026-11-20: a card that does not say enough to change code, or that says
        // nothing at all yet (still being written), is parked and looked at again later. A
        // resumed turn already passed this check. D3: an approved group skips it; an automatic
        // group (W17 D3, no approval) gets one assessment over the parent and its children.
        let fresh = round == 0 && run.owner_answer.is_none();
        match (run.targets.as_slice(), run.group.as_ref()) {
            ([only], None)
                if fresh
                    && !self
                        .details_ready(
                            &only.item,
                            run.parent,
                            &only.comments,
                            run.parent_comments,
                            thread,
                        )
                        .await =>
            {
                return false;
            }
            (targets, Some(g))
                if fresh
                    && g.approval == 0
                    && !self
                        .group_details_ready(head, run.parent_comments, targets, thread)
                        .await =>
            {
                return false;
            }
            _ => {}
        }
        // Owner 2026-11-20: the thread shows the card's own fields and its parent's, then every
        // comment, before the first turn — the owner reads what the prompt got. D7 (2026-11-29):
        // only as the attached `WI-<id>-details.txt`, never inline.
        let files = if round == 0 {
            let kids: Vec<(WorkItem, Vec<Comment>)> = run
                .targets
                .iter()
                .map(|t| (t.item.clone(), t.comments.clone()))
                .collect();
            if let Some(p) = run.parent.or(run.group.as_ref().map(|_| head)) {
                log_parent_title(p, &kids);
            }
            let text = match (run.parent, run.group.is_some()) {
                (Some(p), _) => prompt::details_file(p, run.parent_comments, &kids),
                (None, true) => prompt::details_file(head, run.parent_comments, &kids),
                (None, false) => prompt::details_file(head, &kids[0].1, &[]),
            };
            vec![File {
                name: format!("WI-{id}-details.txt"),
                bytes: text.into_bytes(),
            }]
        } else {
            Vec::new()
        };
        let matched: Vec<String> = std::iter::once(head)
            .chain(run.targets.iter().map(|t| &t.item))
            .flat_map(|i| scope_match(&self.cfg, i).1)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        tracing::info!(
            id,
            scope = ?self.run_scope(run),
            matched = %if matched.is_empty() { "none".to_owned() } else { matched.join(",") },
            "work: scope resolved"
        );
        let head_msg = Message {
            content: self.head_text(run, title, round),
            files,
            ..Message::default()
        };
        self.send(thread, &head_msg).await;
        // Children written In Progress before a failure keep that state (no rollback, design
        // Failure rules); the log and the note name them.
        let mut written: Vec<i64> = Vec::new();
        for t in &run.targets {
            let child = t.item.id;
            let Err(e) = self
                .azdo
                .set_state(child, &self.cfg.in_progress_state)
                .await
            else {
                written.push(child);
                continue;
            };
            if run.group.is_some() {
                tracing::error!(parent = id, child, state = %self.cfg.in_progress_state, error = %e, written = ?written, next = "every target failed, no code turn; written children keep the state", "work: group state write failed");
            } else {
                tracing::error!(id, state = %self.cfg.in_progress_state, error = %e, "work: state write failed");
            }
            self.say(
                thread,
                &t!(
                    th: format!("❌ ตั้งสถานะการ์ด WI #{child} เป็น `{}` ไม่ได้: {e}", self.cfg.in_progress_state),
                    en: format!("❌ Could not set WI #{child} to `{}`: {e}", self.cfg.in_progress_state)
                ),
            )
            .await;
            let note = if run.group.is_some() {
                let kept = if written.is_empty() {
                    String::new()
                } else {
                    let names: Vec<String> = written.iter().map(|c| format!("WI #{c}")).collect();
                    format!(
                        "; already {} (no rollback): {}",
                        self.cfg.in_progress_state,
                        names.join(", ")
                    )
                };
                format!(
                    "state -> {} on WI #{child}: {e}{kept}",
                    self.cfg.in_progress_state
                )
            } else {
                format!("state -> {}: {e}", self.cfg.in_progress_state)
            };
            self.fail_all(&ids, &note);
            return false;
        }
        true
    }

    /// Clean-tree check, then the run's branch from `origin/<base>` named from `head` and
    /// `title` (G4 step 6); every row of `ids` gets it. None = every row of `ids` failed.
    async fn cut_branch(
        &self,
        head: &WorkItem,
        title: &str,
        thread: u64,
        ids: &[i64],
    ) -> Option<String> {
        let id = head.id;
        let repo = self.cfg.repo_path.clone();
        let r = repo.clone();
        let clean = tokio::task::spawn_blocking(move || git::is_clean(&r))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        match clean {
            Err(e) => {
                self.say(
                    thread,
                    &t!(
                        th: format!("❌ อ่านสถานะ git ไม่ได้: {e}"),
                        en: format!("❌ Cannot read the git status: {e}")
                    ),
                )
                .await;
                self.fail_all(ids, &format!("git status: {e}"));
                return None;
            }
            Ok(false) => {
                tracing::warn!(id, repo = %repo, reason = "dirty tree", "work: card refused");
                self.say(
                    thread,
                    &t!(
                        th: format!("❌ `{repo}` มีไฟล์ค้างอยู่ (uncommitted/untracked) — เคลียร์ให้เกลี้ยงก่อน การ์ดนี้จะลองใหม่รอบหน้า"),
                        en: format!("❌ `{repo}` has leftover files (uncommitted/untracked) — clean it up; this card retries next round")
                    ),
                )
                .await;
                self.fail_all(ids, "working tree was dirty");
                return None;
            }
            Ok(true) => {}
        }
        let (store, bcfg, base, r) = (
            self.store.clone(),
            self.cfg.branch.clone(),
            self.cfg.base_branch.clone(),
            repo.clone(),
        );
        // Named from the head card (G4 step 6): its type and ticket, the edited title's slug.
        let (kind, ticket_title, slug, tags, now) = (
            head.work_item_type.clone(),
            head.title.clone(),
            title.to_owned(),
            head.tags.clone(),
            self.local_now(),
        );
        let cut = tokio::task::spawn_blocking(move || {
            let name = branch::build_branch_name(
                &bcfg,
                &store,
                id,
                &kind,
                &ticket_title,
                &slug,
                &tags,
                now,
                &|n| git::branch_exists(&r, n),
            )?;
            let sha = git::create_branch(&r, &base, &name)?;
            Ok::<_, String>((name, sha))
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        let (branch_name, cut_sha) = match cut {
            Ok(v) => v,
            Err(e) => {
                self.say(
                    thread,
                    &t!(
                        th: format!("❌ ตัด branch ไม่สำเร็จ: {e}"),
                        en: format!("❌ Could not cut the branch: {e}")
                    ),
                )
                .await;
                self.fail_all(ids, &format!("branch: {e}"));
                return None;
            }
        };
        for child in ids {
            self.patch(
                *child,
                &Patch {
                    status: Some(IMPLEMENTING.into()),
                    branch_name: Some(branch_name.clone()),
                    note: Some(String::new()),
                    ..Patch::default()
                },
            );
        }
        tracing::info!(id, branch = %branch_name, sha = %cut_sha, "work: branch cut");
        self.say(
            thread,
            &t!(
                th: format!("🌿 ตัด branch `{branch_name}` จาก `origin/{}` (`{cut_sha}`) แล้ว — เริ่มแก้โค้ด", self.cfg.base_branch),
                en: format!("🌿 Cut branch `{branch_name}` from `origin/{}` (`{cut_sha}`) — editing the code", self.cfg.base_branch)
            ),
        )
        .await;
        let r = repo.clone();
        let current = tokio::task::spawn_blocking(move || git::current_branch(&r))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        if current.as_deref() != Ok(branch_name.as_str()) {
            let seen = current.unwrap_or_else(|e| e);
            tracing::error!(id, expected = %branch_name, seen = %seen, "work: branch moved before implementation");
            self.say(
                thread,
                &t!(
                    th: format!("❌ branch ปัจจุบันเป็น `{seen}` ไม่ใช่ `{branch_name}` — ไม่เริ่มแก้โค้ด"),
                    en: format!("❌ The current branch is `{seen}`, not `{branch_name}` — not starting the code edit")
                ),
            )
            .await;
            self.fail_all(ids, "branch changed before implementation");
            return None;
        }
        Some(branch_name)
    }

    /// D4: back onto the branch a [`WAITING_KEY`] card left, keeping the edits its turn made before
    /// the auth error. None = the branch is gone or cannot be checked out (the caller cuts a new one).
    async fn resume_branch(&self, name: &str, thread: u64, ids: &[i64]) -> Option<String> {
        let (repo, n) = (self.cfg.repo_path.clone(), name.to_owned());
        let switched = tokio::task::spawn_blocking(move || {
            if !git::branch_exists(&repo, &n) {
                return Err("branch is gone".to_owned());
            }
            let opts = common::process::GitOpts::default();
            let out = common::process::git(std::path::Path::new(&repo), &["switch", &n], &opts)
                .map_err(|e| e.to_string())?;
            match out.exit_code {
                Some(0) => Ok(()),
                _ => Err(out.stderr.trim().to_owned()),
            }
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        if let Err(e) = switched {
            tracing::warn!(ids = ?ids, branch = name, error = %e, next = "a new branch is cut", "work: key-wait branch not resumed");
            return None;
        }
        for id in ids {
            self.patch(*id, &Patch::status(IMPLEMENTING, ""));
        }
        tracing::info!(ids = ?ids, branch = name, "work: resumed on the key-wait branch");
        self.say(
            thread,
            &t!(
                th: format!("🔑 ทำต่อบน branch `{name}` เดิม"),
                en: format!("🔑 Continuing on the same branch `{name}`")
            ),
        )
        .await;
        Some(name.to_owned())
    }

    /// The per-parent middle of [`Self::run`] and [`Self::run_parent_batch`] on the checked-out
    /// `branch_name`: implementation turn (gate / auto-answer), diff, already-done claim,
    /// optional sync-docs turn, local commit + hook fix rounds. [`Step::Dropped`] = every row is
    /// failed, parked or already handled; `batch` = the tree is shared with earlier parents'
    /// commits, so a gate or an already-done claim never leaves or deletes the branch (the
    /// caller drops the uncommitted edits) and the prompt says the earlier work is finished.
    async fn implement(
        &self,
        run: &Run<'_>,
        thread: u64,
        branch_name: &str,
        title: &str,
        batch: Option<&[i64]>,
    ) -> Step {
        let head = run.head;
        let id = head.id;
        let ids = run.ids();
        let round = run.round();
        let owner_answer = run.owner_answer.clone();
        let repo = self.cfg.repo_path.clone();
        let branch_name = branch_name.to_owned();
        let mut prompt = match run.group.as_ref() {
            Some(edit) => {
                let kids: Vec<(WorkItem, Vec<Comment>)> = run
                    .targets
                    .iter()
                    .map(|t| (t.item.clone(), t.comments.clone()))
                    .collect();
                log_parent_title(head, &kids);
                prompt::group_prompt(
                    &self.cfg,
                    head,
                    run.parent_comments,
                    &kids,
                    &branch_name,
                    edit.title.as_deref(),
                    edit.instructions.as_deref(),
                    owner_answer.as_deref(),
                    round,
                )
            }
            None => {
                if let Some(p) = run.parent {
                    log_parent_title(p, &[(head.clone(), run.targets[0].comments.clone())]);
                }
                prompt::impl_prompt(
                    &self.cfg,
                    head,
                    run.parent,
                    &run.targets[0].comments,
                    run.parent_comments,
                    &branch_name,
                    owner_answer.as_deref(),
                    round,
                )
            }
        };
        if let Some(earlier) = batch.filter(|e| !e.is_empty()) {
            prompt.push_str(&prompt::batch_note(earlier));
        }
        let Some((reply, mut posted)) = self
            .turn_posted(prompt, thread, self.cfg.impl_timeout)
            .await
        else {
            self.say(
                thread,
                &t!(
                    th: format!(
                        "❌ แก้โค้ดไม่เสร็จใน {} วินาที — branch `{branch_name}` ยังอยู่ ไปดูของที่ค้างไว้เองได้",
                        self.cfg.impl_timeout.as_secs()
                    ),
                    en: format!(
                        "❌ The code edit did not finish in {} s — branch `{branch_name}` is still there, check what was left behind",
                        self.cfg.impl_timeout.as_secs()
                    )
                ),
            )
            .await;
            self.fail_all(&ids, "implementation timed out");
            return Step::Dropped;
        };
        if reply.starts_with(crate::auth_alert::AUTH_MARK) {
            self.park_for_key(&ids, thread, &reply, posted).await;
            return Step::Dropped;
        }
        if crate::kill_job::is_error_result(&reply) {
            self.say(
                thread,
                &t!(
                    th: format!("❌ backend ตอบ error ตอนแก้โค้ด — branch `{branch_name}` ยังอยู่"),
                    en: format!("❌ The backend returned an error while editing code — branch `{branch_name}` is still there")
                ),
            )
            .await;
            self.fail_all(&ids, "implementation errored");
            return Step::Dropped;
        }
        // Owner 2026-11-20: the only way a turn may stop and ask. `!work` is full auto: the bot
        // answers the question itself and the turn carries on. With `AZDO_AUTO_ANSWER` off, or
        // past `GATE_AUTO_ROUNDS`, the card parks and `watch_waits` resumes it with the owner's
        // answer.
        let mut reply = reply;
        let mut asked = 0u32;
        while let Some(gate) = prompt::parse_gate(&reply) {
            if !self.cfg.auto_answer || asked >= GATE_AUTO_ROUNDS {
                // The resumed turn starts from a clean tree on a fresh branch cut by the answer;
                // in a batch the caller drops only this parent's edits and keeps the branch.
                if batch.is_none() {
                    let (r, base, name) = (
                        repo.clone(),
                        self.cfg.base_branch.clone(),
                        branch_name.clone(),
                    );
                    let dropped =
                        tokio::task::spawn_blocking(move || git::discard_to(&r, &base, &name))
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()));
                    if let Err(e) = dropped {
                        tracing::warn!(id, branch = %branch_name, error = %e, "work: gate cleanup failed");
                    }
                }
                self.park_for_answer(&ids, thread, &gate).await;
                return Step::Dropped;
            }
            asked += 1;
            tracing::info!(id, round = asked, "work: answering the gate bot-side");
            self.say(
                thread,
                &t!(
                    th: format!(
                        "🤔 LLM ถามกลับ — ระบบตัดสินใจเอง (รอบ {asked}/{GATE_AUTO_ROUNDS})"
                    ),
                    en: format!(
                        "🤔 The model asked a question — deciding it bot-side (round {asked}/{GATE_AUTO_ROUNDS})"
                    )
                ),
            )
            .await;
            let answered = self
                .turn_posted(prompt::answer_prompt(&gate), thread, self.cfg.impl_timeout)
                .await;
            if let Some((r, p)) = &answered
                && r.starts_with(crate::auth_alert::AUTH_MARK)
            {
                self.park_for_key(&ids, thread, r, *p).await;
                return Step::Dropped;
            }
            match answered {
                Some((r, p)) if !crate::kill_job::is_error_result(&r) => {
                    reply = r;
                    posted = p;
                }
                _ => {
                    self.say(
                        thread,
                        t!(
                            th: "❌ backend ไม่ได้ตอบคำถามของตัวเอง — หยุดงานไว้ก่อน",
                            en: "❌ The backend did not answer its own question — stopping the card"
                        ),
                    )
                    .await;
                    self.fail_all(&ids, "gate answer failed");
                    return Step::Dropped;
                }
            }
        }
        // A job-path reply is already in the thread (the job posted it, marker line included).
        if !posted {
            self.say(thread, prompt::strip_already_done(&reply).trim())
                .await;
        }
        let r = repo.clone();
        let diff = tokio::task::spawn_blocking(move || git::diff_report(&r))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        let (mut stat, mut full) = match diff {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(id, error = %e, "work: diff unreadable");
                self.say(
                    thread,
                    &t!(
                        th: format!("⚠️ แก้โค้ดเสร็จแล้ว แต่อ่าน diff ไม่ได้: {e}"),
                        en: format!("⚠️ The code edit is done, but the diff is unreadable: {e}")
                    ),
                )
                .await;
                self.fail_all(&ids, &format!("diff: {e}"));
                return Step::Dropped;
            }
        };
        if full.trim().is_empty() {
            if let Some((claim, reason)) = prompt::parse_already_done(&reply)
                && self
                    .already_done(run, thread, &branch_name, &claim, &reason, batch.is_none())
                    .await
            {
                return Step::Dropped;
            }
            self.say(
                thread,
                &t!(
                    th: format!("⚠️ จบงานแล้วแต่ไม่มีไฟล์เปลี่ยนเลยบน branch `{branch_name}` — แผน/คำสั่งอาจไม่ได้ถูกลงมือจริง"),
                    en: format!("⚠️ Finished, but no file changed on branch `{branch_name}` — the work may not have been carried out")
                ),
            )
            .await;
            self.fail_all(&ids, "no changes in working tree");
            return Step::Dropped;
        }
        // W12 (owner 2026-12-09): one sync-docs turn on the card branch, after the code change and
        // before the commit, so the docs it edits ride in the same commit and merge. A batch runs
        // it once after its last parent ([`Self::run_parent_batch`]).
        if batch.is_none() && self.cfg.sync_docs_turn {
            self.sync_docs_turn(id, thread, &branch_name).await;
            let r = repo.clone();
            let again = tokio::task::spawn_blocking(move || git::diff_report(&r))
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            match again {
                Ok((s, f)) => {
                    tracing::info!(
                        id,
                        branch = %branch_name,
                        files_before = diff_files(&full),
                        files_after = diff_files(&f),
                        "work: sync-docs turn done"
                    );
                    (stat, full) = (s, f);
                }
                Err(e) => tracing::warn!(
                    id,
                    branch = %branch_name,
                    error = %e,
                    next = "commit continues; the posted diff predates sync-docs",
                    "work: diff unreadable after sync-docs"
                ),
            }
        }
        // ROADMAP3 M1: a Conventional Commits subject (the target repo's `commit-msg` hook judges
        // it), body = the `#<parent> #<id>` mention line + card url + branch; a hook rejection
        // gets a fix turn and a retry.
        // W2: every target on one line, then each target's url. docs/designs/work-parent-link.md:
        // the line is `#<parent> #<c1> ...` (Azure Repos mentions), also the merge trailer.
        let mention = mention_line(&run.mention_ids());
        let subject = prompt::commit_subject(
            &self.cfg.commit_subject_format,
            &branch::branch_type_for(&self.cfg.branch, &head.work_item_type),
            &branch::ticket_for(&self.cfg.branch, id, &head.title, &head.tags),
            id,
            title,
        );
        let urls: Vec<String> = run.targets.iter().map(|t| self.card_url(&t.item)).collect();
        let body = format!(
            "{mention}\n{}\nbranch {branch_name} · backend {}",
            urls.join("\n"),
            self.cfg.backend
        );
        let sha = match self.commit_with_hooks(id, thread, &subject, &body).await {
            Ok(sha) => sha,
            Err(e) => {
                tracing::error!(id, branch = %branch_name, error = %e, next = "every target failed", "work: commit failed");
                self.say(
                    thread,
                    &t!(
                        th: format!("❌ commit ไม่สำเร็จ: {e}"),
                        en: format!("❌ The commit failed: {e}")
                    ),
                )
                .await;
                // The note keeps the hook's first line (the argv echo holds the body).
                let why = e.split_once(" failed: ").map_or(e.as_str(), |(_, w)| w);
                let first = why.lines().find(|l| !l.trim().is_empty()).unwrap_or(why);
                self.fail_all(&ids, &format!("commit: {first}"));
                return Step::Dropped;
            }
        };
        tracing::info!(id, branch = %branch_name, sha = %sha, "work: committed");
        Step::Committed { sha, stat, full }
    }

    /// `git add --all` + commit in `repo_path`; a hook rejection gets [`Self::hook_fix_round`]s
    /// and a retry. The short sha, or the last commit error once the rounds are spent.
    async fn commit_with_hooks(
        &self,
        id: i64,
        thread: u64,
        subject: &str,
        body: &str,
    ) -> Result<String, String> {
        let repo = self.cfg.repo_path.clone();
        self.commit_dir_with_hooks(id, thread, &repo, None, subject, body)
            .await
    }

    /// [`Self::commit_with_hooks`] in `repo`; `paths` = commit only those (the wrapper), else all.
    async fn commit_dir_with_hooks(
        &self,
        id: i64,
        thread: u64,
        repo: &str,
        paths: Option<&[String]>,
        subject: &str,
        body: &str,
    ) -> Result<String, String> {
        let repo = repo.to_owned();
        let mut hook_round = 0;
        loop {
            let (r, s, b) = (repo.clone(), subject.to_owned(), body.to_owned());
            let p = paths.map(<[String]>::to_vec);
            let committed = tokio::task::spawn_blocking(move || match p {
                Some(p) => git::commit_paths(&r, &p, &s, &b),
                None => git::commit_all(&r, &s, &b),
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            match committed {
                Ok(sha) => return Ok(sha),
                Err(e) => {
                    if !self
                        .hook_fix_round(id, thread, &repo, "git commit", &e, &mut hook_round)
                        .await
                    {
                        return Err(e);
                    }
                }
            }
        }
    }

    /// Pushes `branch_name`, merges it into the base branch with the `mention` trailer and
    /// pushes that. The full merge sha; None = every row of `ids` failed (push or merge).
    async fn push_and_merge(
        &self,
        id: i64,
        thread: u64,
        ids: &[i64],
        branch_name: &str,
        mention: &str,
    ) -> Option<String> {
        let repo = self.cfg.repo_path.clone();
        let branch_name = branch_name.to_owned();
        let mention = mention.to_owned();
        let (r, name) = (repo.clone(), branch_name.clone());
        let pushed = tokio::task::spawn_blocking(move || git::push(&r, &name))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        if let Err(e) = pushed {
            tracing::error!(id, branch = %branch_name, error = %e, "work: push failed");
            self.say(
                thread,
                &t!(
                    th: format!("❌ push branch ไม่สำเร็จ: {e}"),
                    en: format!("❌ Pushing the branch failed: {e}")
                ),
            )
            .await;
            self.fail_all(ids, &format!("push: {e}"));
            return None;
        }
        tracing::info!(id, branch = %branch_name, "work: pushed");
        let (r, base, name) = (
            repo.clone(),
            self.cfg.base_branch.clone(),
            branch_name.clone(),
        );
        let mut merged = {
            let (r, base, name, m) = (r.clone(), base.clone(), name.clone(), mention.clone());
            tokio::task::spawn_blocking(move || git::merge_into_base(&r, &base, &name, &m))
                .await
                .unwrap_or_else(|e| Err(git::MergeError::Other(e.to_string())))
        };
        // docs/designs/work-merge-conflict.md D2: a rebase conflict gets LLM fix rounds, then
        // the merge runs again (the rebase is already done, so it only pushes and merges).
        if let Err(git::MergeError::Conflict { files }) = &merged {
            let files = files.clone();
            match self
                .conflict_fix(id, thread, &branch_name, files.clone())
                .await
            {
                Ok(()) => {
                    tracing::info!(id, branch = %branch_name, "work: conflict fixed");
                    let (r, base, name, m) = (r.clone(), base.clone(), name.clone(), mention);
                    merged = tokio::task::spawn_blocking(move || {
                        git::merge_into_base(&r, &base, &name, &m)
                    })
                    .await
                    .unwrap_or_else(|e| Err(git::MergeError::Other(e.to_string())));
                }
                Err(reason) => {
                    tracing::error!(
                        id, branch = %branch_name, files = %files.join(","),
                        reason = %reason, "work: conflict fix failed"
                    );
                    let (r, b) = (r.clone(), base.clone());
                    let aborted = tokio::task::spawn_blocking(move || git::rebase_abort(&r, &b))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                    if let Err(e) = aborted {
                        tracing::error!(id, error = %e, "work: rebase abort failed");
                    }
                    merged = Err(git::MergeError::Other(format!(
                        "merge conflict: {} ({reason})",
                        files.join(", ")
                    )));
                }
            }
        }
        let merge_full = match merged {
            Ok(sha) => sha,
            Err(e) => {
                let e = e.to_string();
                tracing::error!(id, branch = %branch_name, error = %e, "work: merge failed");
                self.say(
                    thread,
                    &t!(
                        th: format!(
                            "❌ merge เข้า `{}` ไม่สำเร็จ: {e}\nbranch `{branch_name}` ยังอยู่ (push แล้ว) — ต้องแก้ conflict เอง",
                            self.cfg.base_branch
                        ),
                        en: format!(
                            "❌ Merging into `{}` failed: {e}\nbranch `{branch_name}` is still there (pushed) — the conflict needs a human",
                            self.cfg.base_branch
                        )
                    ),
                )
                .await;
                self.fail_all(ids, &format!("merge: {e}"));
                return None;
            }
        };
        tracing::info!(id, branch = %branch_name, merge = %merge_full, "work: merged");
        Some(merge_full)
    }

    /// docs/designs/work-wrapper-commit.md D2: after the code merge, commit the wrapper files the
    /// run's session wrote (since `since`, unix nanos) and push the wrapper's branch. Never fatal:
    /// a failure is a thread line and a WARN, the code merge stays.
    async fn commit_wrapper(&self, runs: &[&Run<'_>], thread: u64, since: u64, merge_full: &str) {
        let Some(first) = runs.first() else {
            return;
        };
        let id = first.head.id;
        let title = first.title();
        let title = common::text::clip_chars(title.trim(), prompt::SUBJECT_TITLE_MAX);
        let subject = if runs.len() > 1 {
            format!("docs(WI-{id} +{}): {title}", runs.len() - 1)
        } else {
            format!("docs(WI-{id}): {title}")
        };
        let mentions: Vec<String> = runs
            .iter()
            .map(|r| mention_line(&r.mention_ids()))
            .collect();
        let merge_sha: String = merge_full.chars().take(9).collect();
        let body = format!("{}\ncode merge {merge_sha}", mentions.join(" "));
        self.commit_wrapper_files(id, thread, since, &subject, &body)
            .await;
    }

    /// Owner 2026-12-11 (docs/designs/work-wrapper-commit.md addendum): after an owner-typed turn
    /// ended in a card thread whose card(s) already merged, commit and push the wrapper files that
    /// turn wrote (ledger stamp >= `since`, unix nanos). Never fatal; skipped while any row of the
    /// thread is not past merge (the card run commits its own docs).
    pub async fn commit_wrapper_after_owner_turn(&self, thread: u64, since: u64) {
        let rows = self.store.thread_rows(thread);
        let Some(first) = rows.first() else {
            return;
        };
        let id = first.work_item_id;
        let merged = |r: &Row| [DEPLOYING, CODES_REVIEW, DONE].contains(&r.status.as_str());
        if !rows.iter().all(merged) {
            tracing::info!(
                id,
                thread,
                reason = "card not merged",
                "work: wrapper commit skipped"
            );
            return;
        }
        let title = common::text::clip_chars(first.title.trim(), prompt::SUBJECT_TITLE_MAX);
        let subject = if rows.len() > 1 {
            format!("docs(WI-{id} +{}): {title}", rows.len() - 1)
        } else {
            format!("docs(WI-{id}): {title}")
        };
        let ids: Vec<i64> = rows.iter().map(|r| r.work_item_id).collect();
        let mut body = mention_line(&ids);
        // `note` of a deploying row is the merge sha (DEPLOYING doc); other rows may carry free text
        if let Some(sha) = rows
            .iter()
            .filter(|r| r.status == DEPLOYING)
            .find_map(|r| r.note.as_deref())
            .filter(|n| n.len() >= 7 && n.chars().all(|c| c.is_ascii_hexdigit()))
        {
            body.push_str(&format!(
                "\ncode merge {}",
                sha.chars().take(9).collect::<String>()
            ));
        }
        self.commit_wrapper_files(id, thread, since, &subject, &body)
            .await;
    }

    async fn commit_wrapper_files(
        &self,
        id: i64,
        thread: u64,
        since: u64,
        subject: &str,
        body: &str,
    ) {
        if !self.cfg.commit_wrapper {
            tracing::info!(
                id,
                reason = "commit_wrapper off",
                "work: wrapper commit skipped"
            );
            return;
        }
        let wrapper = self.cfg.docs_path.trim().to_owned();
        if wrapper.is_empty()
            || wrapper::norm_root(&wrapper) == wrapper::norm_root(&self.cfg.repo_path)
        {
            tracing::info!(
                id,
                reason = "no separate wrapper",
                "work: wrapper commit skipped"
            );
            return;
        }
        let session = match self.host.prepare_session(thread) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(id, thread, error = %e, next = "wrapper not committed", "work: wrapper commit skipped, no session dir");
                return;
            }
        };
        let w = wrapper.clone();
        let status = tokio::task::spawn_blocking(move || git::status_porcelain(&w))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        let status = match status {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(id, wrapper = %wrapper, error = %e, next = "wrapper not committed", "work: wrapper status failed");
                return;
            }
        };
        let (files, foreign) = wrapper::wrapper_files(&session, &wrapper, since, &status);
        if !foreign.is_empty() {
            let list = foreign.join(", ");
            tracing::info!(id, files = %list, "work: wrapper files not written by this card");
            self.say(
                thread,
                &t!(
                    th: format!("⚠️ ไฟล์ wrapper ที่ไม่ได้ commit (การ์ดนี้ไม่ได้เขียน): {list}"),
                    en: format!("⚠️ wrapper files not committed (not written by this card): {list}")
                ),
            )
            .await;
        }
        if files.is_empty() {
            tracing::info!(id, reason = "no files", "work: wrapper commit skipped");
            return;
        }
        let w = wrapper.clone();
        let pulled = tokio::task::spawn_blocking(move || git::pull_rebase(&w))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        if let Err(e) = pulled {
            self.wrapper_failed(id, thread, "pull", &e).await;
            return;
        }
        let sha = match self
            .commit_dir_with_hooks(id, thread, &wrapper, Some(&files), subject, body)
            .await
        {
            Ok(s) => s,
            Err(e) => {
                self.wrapper_failed(id, thread, "commit", &e).await;
                return;
            }
        };
        let w = wrapper.clone();
        let pushed = tokio::task::spawn_blocking(move || git::push_current(&w))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        if let Err(e) = pushed {
            self.wrapper_failed(id, thread, "push", &e).await;
            return;
        }
        let sha7: String = sha.chars().take(7).collect();
        let n = files.len();
        tracing::info!(id, files = %files.join(","), sha = %sha7, "work: wrapper commit");
        self.say(
            thread,
            &t!(
                th: format!("📝 wrapper: {sha7} · {n} ไฟล์ push แล้ว"),
                en: format!("📝 wrapper: {sha7} · {n} files pushed")
            ),
        )
        .await;
    }

    async fn wrapper_failed(&self, id: i64, thread: u64, step: &str, error: &str) {
        tracing::warn!(id, step, error = %error, next = "code merge stays; wrapper files stay uncommitted or unpushed", "work: wrapper push failed");
        let why = common::text::clip_chars(error, 300);
        self.say(
            thread,
            &t!(
                th: format!("⚠️ wrapper {step} ไม่สำเร็จ (โค้ด merge แล้ว): {why}"),
                en: format!("⚠️ wrapper {step} failed (the code is merged): {why}")
            ),
        )
        .await;
    }

    /// After the merge, per run (one parent of a batch): the `ArtifactLink` to the merge commit,
    /// then the deploy gate (commit link + `deploying`) or the commit link + Code Review. Returns
    /// the rows that went on.
    async fn land(&self, run: &Run<'_>, thread: u64, sha: &str, merge_full: &str) -> Vec<i64> {
        self.add_merge_links(run, thread, merge_full).await;
        // Discord text shows 7 chars; the deploy row keeps a prefix `own_build` matches.
        let merge_sha: String = merge_full.chars().take(7).collect();
        // Deploy gate (docs/designs/work-deploy-gate.md): the link now, Code Review only once
        // `watch_deploys` sees the pipeline stage pass.
        if self.cfg.deploy_pipeline_id > 0 {
            self.add_links(run, thread, sha).await;
            self.arm_deploy(run, sha, &merge_sha)
        } else {
            self.link_and_review(run, thread, sha, "").await
        }
    }

    /// The tail of [`Self::run`]: [`Self::land`], then the thread summary (merged / sent for
    /// review, stat, diff).
    #[allow(clippy::too_many_arguments)] // the run's own values, one summary
    async fn report_run(
        &self,
        run: &Run<'_>,
        thread: u64,
        branch_name: &str,
        sha: &str,
        stat: &str,
        full: String,
        merge_full: &str,
        since: u64,
    ) {
        let id = run.head.id;
        let ids = run.ids();
        let reviewed = self.land(run, thread, sha, merge_full).await;
        self.commit_wrapper(&[run], thread, since, merge_full).await;
        if reviewed.is_empty() {
            return;
        }
        let merge_sha: String = merge_full.chars().take(7).collect();
        let link = self.commit_url(sha);
        let gate = self.cfg.deploy_pipeline_id > 0;
        let stat = if stat.trim().is_empty() {
            "(no stat)"
        } else {
            stat.trim()
        };
        if gate {
            let stage = &self.cfg.deploy_stage;
            let base = &self.cfg.base_branch;
            self.say(
                thread,
                &t!(
                    th: format!(
                        "### 🚀 merge เข้า `{base}` แล้ว — รอ CI stage \"{stage}\" ก่อนส่งรีวิว — WI #{id}\nbranch `{branch_name}` (`{sha}`) → merge `{merge_sha}` · link commit: {}\n```\n{stat}\n```",
                        if link.is_empty() { "(ไม่ได้ตั้ง AZDO_REPO_NAME)".to_owned() } else { link.clone() }
                    ),
                    en: format!(
                        "### 🚀 Merged into `{base}` — waiting for CI stage \"{stage}\" before review — WI #{id}\nbranch `{branch_name}` (`{sha}`) → merge `{merge_sha}` · commit link: {}\n```\n{stat}\n```",
                        if link.is_empty() { "(AZDO_REPO_NAME is not set)".to_owned() } else { link.clone() }
                    )
                ),
            )
            .await;
        } else {
            self.say_review_sent(
                run,
                thread,
                branch_name,
                sha,
                &merge_sha,
                &link,
                stat,
                &reviewed,
            )
            .await;
            self.say_not_reviewed(thread, &ids, &reviewed).await;
        }
        self.post_diff(thread, id, full).await;
        if gate {
            return;
        }
        match run.group {
            None => tracing::info!(id, branch = %branch_name, "work: card in code review"),
            Some(_) => {
                tracing::info!(parent = id, children = ?reviewed, sha = %sha, branch = %branch_name, "work: group in code review")
            }
        }
    }

    /// The run's diff in the thread: inline up to [`INLINE_DIFF_MAX`] chars, else `WI-<id>.diff`.
    async fn post_diff(&self, thread: u64, id: i64, full: String) {
        if full.chars().count() <= INLINE_DIFF_MAX {
            self.say(thread, &format!("```diff\n{full}\n```")).await;
        } else {
            let msg = Message {
                content: t!(th: "diff เต็มอยู่ในไฟล์แนบ", en: "The full diff is in the attached file")
                    .into(),
                files: vec![File {
                    name: format!("WI-{id}.diff"),
                    bytes: full.into_bytes(),
                }],
                ..Message::default()
            };
            self.send(thread, &msg).await;
        }
    }

    /// The gate-off `🔍 ส่งรีวิวแล้ว` message of [`Self::run`] (branch, merge, state, link, stat).
    #[allow(clippy::too_many_arguments)] // the run's own values, one message
    async fn say_review_sent(
        &self,
        run: &Run<'_>,
        thread: u64,
        branch_name: &str,
        sha: &str,
        merge_sha: &str,
        link: &str,
        stat: &str,
        reviewed: &[i64],
    ) {
        let id = run.head.id;
        let link = link.to_owned();
        // WN.W2.2: a group names only the children whose code-review write went in.
        let names = |list: &[i64]| -> String {
            list.iter()
                .map(|c| format!("WI #{c}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let children = if run.group.is_some() {
            let list = names(reviewed);
            t!(
                th: format!("\nchild ที่ส่งรีวิวแล้ว: {list}"),
                en: format!("\nChildren sent for review: {list}")
            )
        } else {
            String::new()
        };
        self.say(
            thread,
            &t!(
                th: format!(
                    "### 🔍 ส่งรีวิวแล้ว — WI #{id}\nbranch `{branch_name}` (`{sha}`) → merge เข้า `{}` (`{merge_sha}`)\nสถานะการ์ด: `{}` · link commit: {}{children}\n```\n{stat}\n```",
                    self.cfg.base_branch,
                    self.cfg.code_review_state,
                    if link.is_empty() { "(ไม่ได้ตั้ง AZDO_REPO_NAME)".to_owned() } else { link }
                ),
                en: format!(
                    "### 🔍 Sent for review — WI #{id}\nbranch `{branch_name}` (`{sha}`) → merged into `{}` (`{merge_sha}`)\nCard state: `{}` · commit link: {}{children}\n```\n{stat}\n```",
                    self.cfg.base_branch,
                    self.cfg.code_review_state,
                    if link.is_empty() { "(AZDO_REPO_NAME is not set)".to_owned() } else { link }
                )
            ),
        )
        .await;
    }

    /// The "not sent for review" line naming the targets whose Code Review write failed.
    async fn say_not_reviewed(&self, thread: u64, ids: &[i64], reviewed: &[i64]) {
        let failed: Vec<String> = ids
            .iter()
            .filter(|c| !reviewed.contains(c))
            .map(|c| format!("WI #{c}"))
            .collect();
        if failed.is_empty() {
            return;
        }
        let list = failed.join(", ");
        self.say(
            thread,
            &t!(
                th: format!("⚠️ ไม่ได้ส่งรีวิว (ตั้งสถานะ `{}` ไม่สำเร็จ — แถวเป็น failed): {list}", self.cfg.code_review_state),
                en: format!("⚠️ Not sent for review (the `{}` write failed — row failed): {list}", self.cfg.code_review_state)
            ),
        )
        .await;
    }

    /// docs/designs/work-card-scope-and-already-fixed.md B: the turn changed nothing and claimed
    /// `claim` already delivers the card. Verified on `origin/<base>`: the unused branch is
    /// dropped, every target gets a comment naming the commit, then [`Self::link_and_review`].
    /// False = the claim was rejected (thread line + WARN); the caller runs the empty-diff failure.
    /// `drop_branch` false (a W18 batch): the shared batch branch is kept.
    async fn already_done(
        &self,
        run: &Run<'_>,
        thread: u64,
        branch_name: &str,
        claim: &str,
        reason: &str,
        drop_branch: bool,
    ) -> bool {
        let id = run.head.id;
        let base = self.cfg.base_branch.clone();
        let (r, c, b) = (self.cfg.repo_path.clone(), claim.to_owned(), base.clone());
        let verified = tokio::task::spawn_blocking(move || git::verify_on_base(&r, &c, &b))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        let (full_sha, subject) = match verified {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(id, sha = %claim, base = %base, error = %e, next = "empty-diff failure path", "work: already-done claim rejected");
                self.say(
                    thread,
                    &t!(
                        th: format!("⚠️ LLM บอกว่างานนี้มีอยู่แล้วใน commit `{claim}` แต่ตรวจไม่ผ่าน: {e}"),
                        en: format!("⚠️ The model says commit `{claim}` already delivers this, but the check failed: {e}")
                    ),
                )
                .await;
                return false;
            }
        };
        let short: String = full_sha.chars().take(9).collect();
        if drop_branch {
            let (r, b, name) = (
                self.cfg.repo_path.clone(),
                base.clone(),
                branch_name.to_owned(),
            );
            let dropped = tokio::task::spawn_blocking(move || git::discard_to(&r, &b, &name))
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            if let Err(e) = dropped {
                tracing::warn!(id, branch = %branch_name, error = %e, "work: already-done cleanup failed");
            }
        }
        let text = t!(
            th: format!("งานนี้มีอยู่แล้วใน {base}: commit {short} — {subject}. เหตุผล: {reason}"),
            en: format!("Already on {base}: commit {short} — {subject}. Reason: {reason}")
        );
        for t in &run.targets {
            let child = t.item.id;
            if let Err(e) = self.azdo.add_comment(child, &text).await {
                tracing::error!(id = child, sha = %short, error = %e, next = "link and state still run", "work: already-done comment failed");
                self.say(
                    thread,
                    &t!(
                        th: format!("⚠️ เขียน comment ใน WI #{child} ไม่ได้: {e}"),
                        en: format!("⚠️ Could not write the comment on WI #{child}: {e}")
                    ),
                )
                .await;
            }
        }
        let reviewed = self
            .link_and_review(run, thread, &short, &format!("already fixed in {short}"))
            .await;
        let ids: Vec<i64> = run.targets.iter().map(|t| t.item.id).collect();
        tracing::info!(id, sha = %full_sha, subject = %subject, targets = ?ids, reviewed = ?reviewed, "work: already done");
        self.say(
            thread,
            &t!(
                th: format!("✅ งานนี้มีอยู่แล้วใน `{base}` (`{short}` {subject}) — ใส่ commit ใน child แล้วส่ง `{}`", self.cfg.code_review_state),
                en: format!("✅ Already on `{base}` (`{short}` {subject}) — the commit is on the child cards, sent to `{}`", self.cfg.code_review_state)
            ),
        )
        .await;
        self.say_not_reviewed(thread, &ids, &reviewed).await;
        true
    }

    /// After the change is on the base branch: the commit link under Related Work and
    /// `code_review_state` on every target, then the Impediment bookkeeping on the rows that
    /// made it (`note` lands in their row). A failed state write fails that row only. Returns the
    /// targets now in Code Review.
    async fn link_and_review(&self, run: &Run<'_>, thread: u64, sha: &str, note: &str) -> Vec<i64> {
        self.add_links(run, thread, sha).await;
        let children: Vec<(i64, bool)> = run.targets.iter().map(|t| (t.item.id, false)).collect();
        let (reviewed, reread) = self
            .send_to_review(run.head.id, run.group.is_some(), thread, &children)
            .await;
        for t in run.targets.iter().filter(|t| reviewed.contains(&t.item.id)) {
            let child = t.item.id;
            // The Impediment round is handed only the fresh comments, so the stored high-water
            // mark must never move backwards.
            let last_comment_id = newest_comment_id(&t.comments)
                .max(self.store.get(child).map_or(0, |row| row.last_comment_id));
            self.patch(
                child,
                &Patch {
                    status: Some(CODES_REVIEW.into()),
                    note: Some(note.to_owned()),
                    sha: Some(sha.to_owned()),
                    attempts: Some(t.attempts),
                    last_comment_id: Some(last_comment_id),
                    rev: Some(reread.get(&child).copied().unwrap_or(t.item.rev)),
                    ..Patch::default()
                },
            );
        }
        reviewed
    }

    /// Deploy gate: every target row goes [`DEPLOYING`] with the commit `sha`, `note` = the merge
    /// sha, and the Impediment bookkeeping (`attempts`, comment mark) the later review needs.
    /// Returns the target ids.
    fn arm_deploy(&self, run: &Run<'_>, sha: &str, merge_sha: &str) -> Vec<i64> {
        let mut armed = Vec::new();
        for t in &run.targets {
            let child = t.item.id;
            let last_comment_id = newest_comment_id(&t.comments)
                .max(self.store.get(child).map_or(0, |row| row.last_comment_id));
            self.patch(
                child,
                &Patch {
                    status: Some(DEPLOYING.into()),
                    note: Some(merge_sha.to_owned()),
                    sha: Some(sha.to_owned()),
                    attempts: Some(t.attempts),
                    last_comment_id: Some(last_comment_id),
                    ..Patch::default()
                },
            );
            armed.push(child);
        }
        tracing::info!(id = run.head.id, ids = ?armed, sha, merge = merge_sha, pipeline = self.cfg.deploy_pipeline_id, stage = %self.cfg.deploy_stage, "work: deploy armed");
        armed
    }

    /// docs/designs/work-parent-link.md B: an `ArtifactLink` to the merge commit `merge_sha`
    /// (full) on the parent and every target. A failure logs and warns in the thread; it never
    /// fails a row.
    async fn add_merge_links(&self, run: &Run<'_>, thread: u64, merge_sha: &str) {
        let ids = run.mention_ids();
        let name = self.cfg.repo_name.trim();
        if name.is_empty() {
            tracing::warn!(id = run.head.id, ids = ?ids, sha = %merge_sha, reason = "no AZDO_REPO_NAME", "work: merge link skipped");
            return;
        }
        let looked_up = self
            .repo_ids
            .get_or_try_init(|| self.azdo.repository(name))
            .await;
        let (repo_id, project_id) = match looked_up {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(id = run.head.id, ids = ?ids, sha = %merge_sha, repo = %name, reason = %format!("repository lookup failed: {e}"), "work: merge link skipped");
                return;
            }
        };
        for child in ids {
            match self
                .azdo
                .add_commit_link(child, project_id, repo_id, merge_sha)
                .await
            {
                Ok(()) => {
                    tracing::info!(id = child, sha = %merge_sha, "work: merge link added");
                }
                Err(e)
                    if e.to_string().contains("HTTP 400")
                        && e.to_string().contains("already exists") =>
                {
                    tracing::info!(id = child, sha = %merge_sha, "work: merge link exists");
                }
                Err(e) => {
                    tracing::error!(id = child, sha = %merge_sha, error = %e, next = "row continues", "work: merge link failed");
                    self.say(
                        thread,
                        &t!(
                            th: format!("⚠️ เพิ่ม link merge commit ใน WI #{child} ไม่ได้: {e}"),
                            en: format!("⚠️ Could not link the merge commit on WI #{child}: {e}")
                        ),
                    )
                    .await;
                }
            }
        }
    }

    /// The commit link under Related Work of every target (a failure WARNs in the thread only).
    async fn add_links(&self, run: &Run<'_>, thread: u64, sha: &str) {
        let link = self.commit_url(sha);
        for t in &run.targets {
            let child = t.item.id;
            if link.is_empty() {
                tracing::warn!(
                    id = child,
                    reason = "no AZDO_REPO_NAME",
                    "work: commit link skipped"
                );
            } else if let Err(e) = self
                .azdo
                .add_link(child, &link, &format!("commit {sha}"))
                .await
            {
                tracing::error!(id = child, url = %link, error = %e, "work: link write failed");
                self.say(
                    thread,
                    &t!(
                        th: format!("⚠️ เพิ่ม link commit ใน Related Work ของ WI #{child} ไม่ได้: {e}"),
                        en: format!("⚠️ Could not add the commit link under Related Work of WI #{child}: {e}")
                    ),
                )
                .await;
            }
        }
    }

    /// `code_review_state` on every `(child, with fields)` in one PATCH each (`with fields` = also
    /// `review_fields`); a failed write fails that row only. Returns the children now in Code
    /// Review and their `rev` read back after the write (the Impediment watermark). `id` = the
    /// run's head (the parent of a group) for the log lines.
    async fn send_to_review(
        &self,
        id: i64,
        group: bool,
        thread: u64,
        children: &[(i64, bool)],
    ) -> (Vec<i64>, HashMap<i64, i64>) {
        let mut reviewed: Vec<i64> = Vec::new();
        for &(child, with_fields) in children {
            let fields: &[(String, String)] = if with_fields {
                &self.cfg.review_fields
            } else {
                &[]
            };
            let Err(e) = self
                .azdo
                .set_review(child, &self.cfg.code_review_state, fields)
                .await
            else {
                reviewed.push(child);
                continue;
            };
            if group {
                tracing::error!(parent = id, child, state = %self.cfg.code_review_state, error = %e, next = "this row failed, the others go to code review", "work: group state write failed");
            } else {
                tracing::error!(id, state = %self.cfg.code_review_state, error = %e, "work: state write failed");
            }
            self.say(
                thread,
                &t!(
                    th: format!(
                        "⚠️ merge ขึ้น `{}` แล้ว แต่ตั้งสถานะ WI #{child} เป็น `{}` ไม่ได้: {e}",
                        self.cfg.base_branch, self.cfg.code_review_state
                    ),
                    en: format!(
                        "⚠️ Merged into `{}`, but WI #{child} could not be set to `{}`: {e}",
                        self.cfg.base_branch, self.cfg.code_review_state
                    )
                ),
            )
            .await;
            self.fail(
                child,
                &format!("state -> {}: {e}", self.cfg.code_review_state),
            );
        }
        if reviewed.is_empty() {
            return (reviewed, HashMap::new());
        }
        // Owner 2026-11-20: the Impediment round waits for content written after this transition,
        // so the row stores the rev Azure DevOps reports once the state write is in — the rev this
        // card carried before the bot's own writes would resume it with no feedback at all.
        let reread: HashMap<i64, i64> = match self.azdo.fetch_by_ids(&reviewed).await {
            Ok(items) => items.into_iter().map(|i| (i.id, i.rev)).collect(),
            Err(e) => {
                tracing::warn!(id, ids = ?reviewed, error = %e, "work: card re-read after Code Review failed");
                HashMap::new()
            }
        };
        (reviewed, reread)
    }

    /// Boot pass: an interrupted implementation fails with a thread notice naming the branch
    /// (the tree is left for the owner); Code Review rows are picked up by the next poll. G6:
    /// one notice per thread, so a group's rows share one.
    pub async fn recover(self: &Arc<Self>) {
        for status in [approval::RUNNING, approval::STOPPING] {
            for batch in self.store.batches_with_status(status) {
                let stored = self.store.batch_cas(
                    batch.id,
                    status,
                    approval::STOPPED,
                    Some("bot restarted"),
                );
                tracing::info!(batch = batch.id, sprint = %batch.sprint_path, reason = "bot restarted", stored, "work: batch stop");
                self.repaint_batch(batch.id).await;
            }
        }
        let mut told: HashSet<u64> = HashSet::new();
        for row in self.store.rows_with_status(IMPLEMENTING) {
            let id = row.work_item_id;
            self.fail(id, "bot restarted during implementation");
            let branch = row.branch_name.clone().unwrap_or_default(); // silent-ok: branch_name is optional, empty in the notice
            if let Some(thread) = row.thread_id
                && !told.insert(thread)
            {
                continue;
            }
            let id = row.group_id.unwrap_or(id);
            if let Some(channel) = row.thread_id.or(self.main) {
                self.say(
                    channel,
                    &t!(
                        th: format!("⚠️ บอทรีสตาร์ทระหว่างแก้โค้ด WI #{id} — branch `{branch}` ยังอยู่ ไปดูของที่ค้างไว้เองได้"),
                        en: format!("⚠️ The bot restarted while editing code for WI #{id} — branch `{branch}` is still there, check what was left behind")
                    ),
                )
                .await;
            }
        }
    }

    fn status_text(&self) -> String {
        let cfg = &self.cfg;
        let poll = if self.poll_enabled() {
            t!(th: "เปิด", en: "on")
        } else {
            t!(th: "ปิด", en: "off")
        };
        let repo = if cfg.repo_path.is_empty() {
            t!(th: "(ไม่ได้ตั้ง)", en: "(not set)")
        } else {
            &cfg.repo_path
        };
        // ROADMAP3 M2: the thread's workspace (one resolver with `thread_of`'s bind).
        let workspace = Self::workspace_path(cfg);
        let repo = if workspace.is_empty() || workspace == repo {
            repo.to_owned()
        } else {
            format!("{repo}` · workspace `{workspace}")
        };
        let rule = pick_rule_text(cfg);
        let waiting = self.store.open_approvals().len();
        let rule = t!(
            th: format!("{rule}\n🗳️ รออนุมัติ {waiting} การ์ด"),
            en: format!("{rule}\n🗳️ waiting for approval: {waiting} card(s)")
        );
        let mut out = t!(
            th: format!(
                "### 📊 Azure DevOps daily work (อัตโนมัติ)\npoll: {poll} · ทุก {}s · {} วัน {:?}\nrepo: `{repo}` · scope `{}` · base `origin/{}`\n{rule}\nตั้งสถานะ: `{}` → `{}` (Done = `{}`, Impediment = {:?}) · แก้ซ้ำได้ {} รอบ",
                cfg.poll_seconds, cfg.work_hours, cfg.work_days, cfg.scope_path, cfg.base_branch,
                cfg.in_progress_state, cfg.code_review_state, cfg.done_state,
                cfg.impediment_states, cfg.max_attempts
            ),
            en: format!(
                "### 📊 Azure DevOps daily work (automatic)\npoll: {poll} · every {}s · {} days {:?}\nrepo: `{repo}` · scope `{}` · base `origin/{}`\n{rule}\nstates: `{}` → `{}` (Done = `{}`, Impediment = {:?}) · up to {} fix rounds",
                cfg.poll_seconds, cfg.work_hours, cfg.work_days, cfg.scope_path, cfg.base_branch,
                cfg.in_progress_state, cfg.code_review_state, cfg.done_state,
                cfg.impediment_states, cfg.max_attempts
            )
        );
        if let Some(line) = self.taskboard_line() {
            out.push('\n');
            out.push_str(&line);
        }
        let rows = self.store.all_rows();
        if rows.is_empty() {
            out.push_str(t!(th: "\nยังไม่มีการ์ดในระบบ", en: "\nNo cards in the system yet"));
            return out;
        }
        let day = self.local_now().format("%Y-%m-%d").to_string();
        let scopes: Vec<String> = if cfg.branch.seq_scope.trim().eq_ignore_ascii_case("day") {
            vec!["day".into()]
        } else {
            let mut s: Vec<String> = cfg.branch.type_map.values().cloned().collect();
            s.push(cfg.branch.default_type.clone());
            s.sort();
            s.dedup();
            s
        };
        out.push_str(&t!(
            th: format!("\nเลขลำดับวันนี้ ({day}):"),
            en: format!("\nToday's sequence numbers ({day}):")
        ));
        for scope in scopes {
            let used = self.store.peek_seq(&day, &scope);
            out.push_str(&t!(
                th: format!("\n- `{scope}` ใช้ไปแล้ว {used}"),
                en: format!("\n- `{scope}` used {used}")
            ));
        }
        out.push_str(t!(th: "\nการ์ด:", en: "\nCards:"));
        for row in rows.iter().take(STATUS_ROWS) {
            let title: String = row.title.chars().take(60).collect();
            out.push_str(&format!(
                "\n{} **#{}** {title} [{}]",
                icon(&row.status),
                row.work_item_id,
                row.status
            ));
            if let Some(b) = row.branch_name.as_deref().filter(|b| !b.is_empty()) {
                out.push_str(&format!(" · `{b}`"));
            }
            if let Some(n) = row.note.as_deref().filter(|n| !n.is_empty()) {
                out.push_str(&format!(" — {n}"));
            }
        }
        out
    }

    /// An approved card starts the row over in `group` (the parent id): no thread, attempts or
    /// mark, so `run_card` opens a fresh thread (owner 2026-11-20, D6).
    fn restart_row(&self, item: &WorkItem, group: i64) {
        if self.store.get(item.id).is_some() {
            tracing::info!(id = item.id, group, "work: forced restart, new thread");
            if let Err(e) = self.store.restart(item.id) {
                tracing::error!(id = item.id, error = %e, "work: restart failed");
            }
        }
        self.store.upsert(item, "");
        self.patch(
            item.id,
            &Patch {
                group_id: Some(group),
                ..Patch::default()
            },
        );
    }

    // ── `!work now` approval cards (docs/designs/work-now-approval.md, W1) ──

    /// The comments for the details file; an unreadable list is named in the file (G2).
    async fn file_comments(&self, id: i64) -> Vec<Comment> {
        match self.azdo.comments(id).await {
            Ok(comments) => comments,
            Err(e) => {
                tracing::warn!(id, error = %e, next = "file says comments unreadable", "work: comments unreadable");
                vec![Comment {
                    id: 0,
                    author: "bot".into(),
                    text: "(comments unreadable)".into(),
                }]
            }
        }
    }

    /// `!work now` (D5): one approval card per parent group in the main channel; nothing starts,
    /// nothing is written to AzDO. An older open card of the same parent is superseded (D6).
    pub async fn post_approvals(&self) -> String {
        if let Some(reason) = self.not_ready() {
            return reason;
        }
        // Current sprint first, then the next one (`!work now` only; the auto loop never sees it).
        let plans = match self.azdo_read(self.azdo.fetch_sprint_plans()).await {
            Ok(plans) => plans,
            Err(summary) => return summary,
        };
        let total: usize = plans
            .iter()
            .flat_map(|(_, groups)| groups)
            .map(|g| g.mine.len())
            .sum();
        let busy = |id: i64| {
            self.store
                .get(id)
                .is_some_and(|row| row.status == DEPLOYING || row.status == CODES_REVIEW)
        };
        let cards = approval::approval_groups(&plans, &self.cfg, busy);
        let Some(main) = self.main else {
            tracing::warn!(
                cards = cards.len(),
                reason = "no main channel",
                "work: approval card not posted"
            );
            return t!(th: "`!work now`: ไม่มี channel หลักให้ส่งการ์ด", en: "`!work now`: no main channel to post the cards in").into();
        };
        let (mut posted, mut superseded, mut children) = (0usize, 0usize, 0usize);
        let mut unposted: Vec<i64> = Vec::new();
        // docs/designs/work-sprint-batch.md: the cards posted in the sprint being walked, in card
        // order; its summary goes out once the walk reaches the next sprint (cards come sprint by
        // sprint).
        let mut batch: Option<(azdo::Sprint, Vec<BatchCard>)> = None;
        for group in &cards {
            if let Some((sprint, list)) = batch.take_if(|(s, _)| s.path != group.sprint.path) {
                self.post_batch(main, &sprint, &list).await;
            }
            let parent = &group.parent;
            for old in self.store.approval_open(parent.id) {
                if !self
                    .store
                    .approval_cas(old.id, approval::OPEN, approval::SUPERSEDED)
                {
                    continue;
                }
                superseded += 1;
                let target = old.channel_id.zip(old.message_id).and_then(|(c, m)| {
                    Some(MessageRef {
                        channel: Id::new_checked(c)?,
                        message: Id::new_checked(m)?,
                    })
                });
                if let Some(target) = target
                    && let Err(e) = self
                        .queue
                        .out()
                        .edit(target, &approval::repaint(approval::SUPERSEDED, &old))
                        .await
                {
                    tracing::warn!(approval = old.id, error = %e, "work: superseded card not repainted");
                }
            }
            let ids: Vec<i64> = group.children.iter().map(|c| c.id).collect();
            let id = match self.store.insert_approval(parent.id, &ids) {
                Ok(id) => id,
                Err(e) => {
                    tracing::error!(parent = parent.id, children = ?ids, error = %e, next = "card skipped", "work: approval row write failed");
                    unposted.push(parent.id);
                    continue;
                }
            };
            self.approval_titles
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(id, parent.title.clone());
            let parent_comments = self.file_comments(parent.id).await;
            let mut kids: Vec<(WorkItem, Vec<Comment>)> = Vec::new();
            for child in group.children.iter().filter(|c| c.id != parent.id) {
                kids.push((child.clone(), self.file_comments(child.id).await));
            }
            let row = Approval {
                id,
                parent_id: parent.id,
                child_ids: ids.clone(),
                channel_id: None,
                message_id: None,
                status: approval::OPEN.into(),
                title: None,
                instructions: None,
            };
            log_parent_title(parent, &kids);
            let mut msg = approval::card(group, &row, &self.card_url(parent));
            msg.files = vec![File {
                name: format!("WI-{}-details.txt", parent.id),
                bytes: prompt::details_file(parent, &parent_comments, &kids).into_bytes(),
            }];
            let Some(message) = self.send(main, &msg).await else {
                tracing::warn!(
                    approval = id,
                    parent = parent.id,
                    next = "row stays open; the next `!work now` supersedes it",
                    "work: approval card not posted"
                );
                unposted.push(parent.id);
                continue;
            };
            if let Err(e) = self.store.set_approval_message(id, main, message) {
                tracing::error!(approval = id, message_id = message, error = %e, next = "superseding cannot repaint it", "work: approval row write failed");
            }
            tracing::info!(approval = id, parent = parent.id, children = ?ids, "work: approval card");
            posted += 1;
            children += ids.len();
            batch
                .get_or_insert_with(|| (group.sprint.clone(), Vec::new()))
                .1
                .push((
                    id,
                    parent.id,
                    parent.title.clone(),
                    if prompt::is_bug(parent) {
                        group.children.len()
                    } else {
                        group.children.iter().filter(|c| prompt::is_bug(c)).count()
                    },
                    group.children.len(),
                ));
        }
        if let Some((sprint, list)) = batch {
            self.post_batch(main, &sprint, &list).await;
        }
        tracing::info!(
            cards = posted,
            superseded,
            children,
            total,
            "work: approval cards posted"
        );
        if !unposted.is_empty() {
            tracing::error!(
                failed = unposted.len(),
                posted,
                parents = ?unposted,
                next = "rows stay open; the next `!work now` supersedes them",
                "work: approval card not posted"
            );
        }
        if posted == 0 && !unposted.is_empty() {
            let failed = unposted.len();
            return t!(
                th: format!("❌ `!work now`: ส่งการ์ดขออนุมัติไม่สำเร็จ {failed} ใบ — ยังไม่มีงานเริ่ม ลอง `!work now` ใหม่"),
                en: format!("❌ `!work now`: {failed} approval card(s) failed to post — nothing started, try `!work now` again")
            );
        }
        if posted == 0 {
            return t!(
                th: "`!work now`: ไม่มีงานที่ยังไม่ Done",
                en: "`!work now`: nothing assigned to you is still open"
            )
            .into();
        }
        t!(
            th: format!("`!work now`: ส่งการ์ดขออนุมัติ {posted} ใบ (ต่อ parent) — กด ✅ เพื่อเริ่ม"),
            en: format!("`!work now`: posted {posted} approval card(s) (one per parent) — press ✅ to start")
        )
    }

    /// One sprint's run-all summary after its cards (`list` = `(approval, parent, title)` in
    /// card order); an older `open`/`stopped` summary of the same sprint is superseded.
    async fn post_batch(&self, main: u64, sprint: &azdo::Sprint, list: &[BatchCard]) {
        for old in self.store.batches_open(&sprint.path) {
            if self
                .store
                .batch_cas(old.id, &old.status, approval::SUPERSEDED, None)
            {
                tracing::info!(batch = old.id, sprint = %sprint.path, "work: batch superseded");
                self.repaint_batch(old.id).await;
            }
        }
        let ids: Vec<i64> = list.iter().map(|c| c.0).collect();
        let cards: Vec<(i64, String, usize)> =
            list.iter().map(|c| (c.1, c.2.clone(), c.3)).collect();
        let lines = approval::batch_lines(sprint, &cards);
        let id = match self
            .store
            .insert_batch(&sprint.path, &sprint.name, &ids, &lines, list)
        {
            Ok(id) => id,
            Err(e) => {
                tracing::error!(sprint = %sprint.path, approvals = ?ids, error = %e, next = "no run-all summary; the cards still work one by one", "work: batch row write failed");
                return;
            }
        };
        let Some(batch) = self.store.batch(id) else {
            tracing::error!(
                batch = id,
                next = "no run-all summary",
                "work: batch row unreadable"
            );
            return;
        };
        let Some(message) = self.send(main, &approval::batch_card(&batch)).await else {
            tracing::error!(batch = id, sprint = %sprint.path, next = "row stays open without a message; the next `!work now` supersedes it", "work: batch summary not posted");
            return;
        };
        if let Err(e) = self.store.set_batch_message(id, main, message) {
            tracing::error!(batch = id, message_id = message, error = %e, next = "later repaints skip it", "work: batch row write failed");
        }
        tracing::info!(batch = id, sprint = %sprint.path, approvals = ?ids, n = ids.len(), "work: batch summary");
    }

    /// `(parent of the card started last, cards of the batch approved so far)`.
    fn batch_progress(&self, batch: &approval::Batch) -> (Option<i64>, usize) {
        let current = batch
            .current_approval
            .and_then(|a| self.store.approval(a))
            .map(|a| a.parent_id);
        let ran = batch
            .approval_ids
            .iter()
            .filter_map(|a| self.store.approval(*a))
            .filter(|a| a.status == approval::APPROVED || a.status == approval::EMPTY)
            .count();
        (current, ran)
    }

    fn batch_edit(&self, batch: &approval::Batch) -> Edit {
        let (current, ran) = self.batch_progress(batch);
        let open: Vec<i64> = batch
            .approval_ids
            .iter()
            .copied()
            .filter(|a| {
                self.store
                    .approval(*a)
                    .is_some_and(|r| r.status == approval::OPEN)
            })
            .collect();
        approval::batch_repaint(batch, current, ran, &open)
    }

    /// Repaints the posted summary from its stored row; a summary never posted is left alone.
    async fn repaint_batch(&self, id: i64) {
        let Some(batch) = self.store.batch(id) else {
            tracing::error!(
                batch = id,
                next = "summary left as it was",
                "work: batch row unreadable"
            );
            return;
        };
        let target = batch.channel_id.zip(batch.message_id).and_then(|(c, m)| {
            Some(MessageRef {
                channel: Id::new_checked(c)?,
                message: Id::new_checked(m)?,
            })
        });
        if let Some(target) = target
            && let Err(e) = self
                .queue
                .out()
                .edit(target, &self.batch_edit(&batch))
                .await
        {
            tracing::warn!(batch = id, status = %batch.status, error = %e, "work: batch summary not repainted");
        }
    }

    /// ▶️ / ⏹ / ▶️ Resume on a sprint summary (`saengharness:work:batch:<verb>:<id>`).
    async fn batch_click(self: &Arc<Self>, mut click: Click, verb: approval::BatchVerb, id: i64) {
        use approval::BatchVerb;
        let Some(batch) = self.store.batch(id) else {
            tracing::info!(batch = id, verb = ?verb, outcome = "missing", "work: batch clicked");
            if let Err(e) = self.queue.out().defer_update(&click.interaction).await {
                tracing::warn!(error = %e, "work: click ack failed");
            }
            return;
        };
        if verb == BatchVerb::Pick {
            // Design D3: picking only stores `selected` and repaints the count.
            let picked: Vec<i64> = click
                .values
                .iter()
                .filter_map(|v| v.parse().ok()) // silent-ok: a non-numeric option value is not ours
                .filter(|a| batch.approval_ids.contains(a))
                .collect();
            if batch.status == approval::OPEN
                && let Err(e) = self.store.set_batch_pick(
                    id,
                    Some(&picked).filter(|p| !p.is_empty()).map(Vec::as_slice),
                    None,
                )
            {
                tracing::error!(batch = id, error = %e, next = "pick not stored", "work: batch row write failed");
            }
            tracing::info!(batch = id, picked = ?picked, "work: batch picked");
            let now = self.store.batch(id).unwrap_or(batch);
            let edit = self.batch_edit(&now);
            self.queue.respond_edit(&mut click.interaction, edit).await;
            return;
        }
        if batch.status == approval::OPEN {
            // The pick of this run: Run all = everything, Bug only = every card's bugs, Run
            // selected = the stored pick.
            let pick = match verb {
                BatchVerb::Bugs => Some((None, Some(approval::BUG_ONLY))),
                BatchVerb::RunSel => batch
                    .selected
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|s| (Some(s), None)),
                BatchVerb::Run => Some((None, None)),
                _ => None,
            };
            match pick {
                Some((sel, filter)) => {
                    if let Err(e) = self.store.set_batch_pick(id, sel, filter) {
                        tracing::error!(batch = id, verb = ?verb, error = %e, next = "run uses the stored pick", "work: batch row write failed");
                    }
                }
                None if verb == BatchVerb::RunSel => {
                    tracing::warn!(
                        batch = id,
                        reason = "nothing picked",
                        next = "click ignored",
                        "work: batch clicked"
                    );
                    if let Err(e) = self.queue.out().defer_update(&click.interaction).await {
                        tracing::warn!(error = %e, "work: click ack failed");
                    }
                    return;
                }
                None => {}
            }
        }
        let won = match verb {
            BatchVerb::Pick => false,
            BatchVerb::Run | BatchVerb::Resume | BatchVerb::Bugs | BatchVerb::RunSel => {
                [approval::OPEN, approval::STOPPED]
                    .iter()
                    .any(|from| self.store.batch_cas(id, from, approval::RUNNING, None))
            }
            BatchVerb::Stop => {
                self.store
                    .batch_cas(id, approval::RUNNING, approval::STOPPING, None)
                    || self.store.batch_cas(
                        id,
                        approval::PAUSED,
                        approval::STOPPED,
                        Some("stopped by owner"),
                    )
            }
        };
        tracing::info!(batch = id, verb = ?verb, sprint = %batch.sprint_path, outcome = if won { "won" } else { "already" }, "work: batch clicked");
        let now = self.store.batch(id).unwrap_or(batch);
        let edit = self.batch_edit(&now);
        self.queue.respond_edit(&mut click.interaction, edit).await;
        if won && !matches!(verb, BatchVerb::Stop | BatchVerb::Pick) {
            let me = self.clone();
            self.spawn(async move { me.run_batch(id).await });
        }
    }

    /// The run loop: every still-`open` card of the batch, in order, one `run_approval` at a time;
    /// stops on ⏹ or on a card that did not end cleanly ([`batch_outcome`]).
    async fn run_batch(&self, id: i64) {
        // Spans every run_approval of the batch, so no restart between cards (WI-403794, 2026-12-11).
        let _busy = common::busy::hold("work-card");
        let Some(batch) = self.store.batch(id) else {
            tracing::error!(
                batch = id,
                next = "nothing runs",
                "work: batch row unreadable"
            );
            return;
        };
        let n = batch.approval_ids.len();
        tracing::info!(batch = id, sprint = %batch.sprint_path, n, one_thread = self.cfg.batch_sprint_one_thread, "work: batch start");
        if self.cfg.batch_sprint_one_thread {
            return self.run_batch_one_thread(id, &batch).await;
        }
        let bug_only = batch.bug_only();
        for (k, aid) in batch.run_ids().into_iter().enumerate() {
            let Some(now) = self.store.batch(id) else {
                tracing::error!(batch = id, next = "loop ends", "work: batch row unreadable");
                return;
            };
            if now.status == approval::STOPPING {
                return self.stop_batch(id, "stopped by owner", None).await;
            }
            if now.status != approval::RUNNING {
                tracing::info!(batch = id, status = %now.status, reason = "not running", "work: batch stop");
                return;
            }
            let Some(row) = self.store.approval(aid) else {
                tracing::warn!(
                    batch = id,
                    approval = aid,
                    reason = "approval row missing",
                    "work: batch card skipped"
                );
                continue;
            };
            if row.status != approval::OPEN
                || !self
                    .store
                    .approval_cas(aid, approval::OPEN, approval::APPROVED)
            {
                tracing::info!(batch = id, approval = aid, parent = row.parent_id, status = %row.status, reason = "not open", "work: batch card skipped");
                continue;
            }
            self.repaint_card(&row, approval::APPROVED).await;
            if let Err(e) = self.store.set_batch_current(id, aid) {
                tracing::error!(batch = id, approval = aid, error = %e, next = "progress shows the previous card", "work: batch row write failed");
            }
            self.repaint_batch(id).await;
            tracing::info!(batch = id, sprint = %batch.sprint_path, approval = aid, parent = row.parent_id, k = k + 1, n, "work: batch card");
            let started = now_ts();
            let parent = row.parent_id;
            let children = row.child_ids.clone();
            let ran = self.run_approval(row.clone(), bug_only).await;
            if matches!(ran, Ran::NoBug) {
                continue;
            }
            let reopened = self
                .store
                .approval(aid)
                .is_some_and(|a| a.status == approval::OPEN);
            // Rows this run touched: an untouched row (a Done child skipped) keeps its old status.
            let rows: Vec<Row> = children
                .iter()
                .filter(|c| self.store.updated_at(**c).is_some_and(|t| t >= started))
                .filter_map(|c| self.store.get(*c))
                .collect();
            let outcome = if reopened {
                BatchOutcome::Failed(format!("WI #{parent} failed: could not start"))
            } else {
                batch_outcome(&rows)
            };
            let thread = rows.iter().find_map(|r| r.thread_id);
            if let Ran::Done(rest) = &ran {
                self.reopen_with_rest(&row, rest).await;
            }
            match outcome {
                BatchOutcome::Clean => {}
                BatchOutcome::Key(provider) => {
                    return self.pause_batch(id, &provider).await;
                }
                BatchOutcome::Failed(reason) | BatchOutcome::Parked(reason) => {
                    return self.stop_batch(id, &reason, thread).await;
                }
            }
        }
        let done = [approval::RUNNING, approval::STOPPING]
            .iter()
            .any(|from| self.store.batch_cas(id, from, approval::FINISHED, None));
        let ran = self
            .store
            .batch(id)
            .map_or(0, |b| self.batch_progress(&b).1);
        tracing::info!(batch = id, sprint = %batch.sprint_path, k = ran, n, stored = done, "work: batch done");
        self.repaint_batch(id).await;
    }

    /// `[azdo] batch_sprint_one_thread` (docs/designs/work-sprint-one-thread.md): every still-`open`
    /// card becomes one [`Run`] and all of them go through one [`Self::run_parent_batch`]: one
    /// thread, one branch, one merge commit. A failed card is dropped, the rest merge; ⏹ is polled
    /// between parents. Ends `done` (with the dropped list) or `stopped` (⏹, or nothing committed).
    /// The caller (`run_batch`) holds the `work-card` busy mark.
    async fn run_batch_one_thread(&self, id: i64, batch: &approval::Batch) {
        let _guard = self.poll_lock.lock().await;
        let n = batch.approval_ids.len();
        let started = now_ts();
        // (approval, prepared card) in card order; `lost` = cards left out with the reason.
        let mut cards: Vec<(Approval, Prepared)> = Vec::new();
        let mut lost: Vec<String> = Vec::new();
        let bug_only = batch.bug_only();
        for aid in batch.run_ids() {
            let Some(row) = self.store.approval(aid) else {
                tracing::warn!(
                    batch = id,
                    approval = aid,
                    reason = "approval row missing",
                    "work: batch card skipped"
                );
                continue;
            };
            if row.status != approval::OPEN
                || !self
                    .store
                    .approval_cas(aid, approval::OPEN, approval::APPROVED)
            {
                tracing::info!(batch = id, approval = aid, parent = row.parent_id, status = %row.status, reason = "not open", "work: batch card skipped");
                continue;
            }
            self.repaint_card(&row, approval::APPROVED).await;
            if let Err(e) = self.store.set_batch_current(id, aid) {
                tracing::error!(batch = id, approval = aid, error = %e, next = "progress shows the previous card", "work: batch row write failed");
            }
            match self.approval_run(&row, false, bug_only).await {
                Ok(prepared) => cards.push((row, prepared)),
                Err(ApprovalSkip::NoBug) => {}
                Err(ApprovalSkip::Reopened(e)) => {
                    lost.push(format!(
                        "WI #{} could not read Azure DevOps: {e}",
                        row.parent_id
                    ));
                }
                Err(ApprovalSkip::Empty) => {}
            }
        }
        self.repaint_batch(id).await;
        let stop = || {
            self.store
                .batch(id)
                .is_none_or(|b| b.status != approval::RUNNING)
        };
        let runs: Vec<Run<'_>> = cards
            .iter()
            .map(|(_, p)| Run {
                head: &p.parent,
                parent: None,
                parent_comments: &p.comments,
                targets: p.targets.clone(),
                owner_answer: None,
                group: Some(p.edit.clone()),
                synced: None,
            })
            .collect();
        tracing::info!(
            batch = id,
            cards = cards.len(),
            lost = lost.len(),
            n,
            "work: batch one thread"
        );
        let unstarted = self.run_parent_batch(runs, "sprint", Some(&stop)).await;
        // Cards never started go back to `open`: ▶️ Resume runs them.
        for (row, p) in &cards {
            if unstarted.contains(&p.parent.id)
                && self
                    .store
                    .approval_cas(row.id, approval::APPROVED, approval::OPEN)
            {
                self.repaint_card(row, approval::OPEN).await;
            }
        }
        let (mut merged, mut thread) = (0usize, None);
        let mut key: Option<String> = None;
        for (row, p) in &cards {
            if unstarted.contains(&p.parent.id) {
                continue;
            }
            self.reopen_with_rest(row, &p.rest).await;
            let rows: Vec<Row> = row
                .child_ids
                .iter()
                .filter(|c| self.store.updated_at(**c).is_some_and(|t| t >= started))
                .filter_map(|c| self.store.get(*c))
                .collect();
            thread = thread.or_else(|| rows.iter().find_map(|r| r.thread_id));
            match batch_outcome(&rows) {
                BatchOutcome::Clean => merged += 1,
                BatchOutcome::Key(provider) => {
                    lost.push(format!("waiting for key {provider}"));
                    key = Some(provider);
                }
                BatchOutcome::Failed(reason) | BatchOutcome::Parked(reason) => lost.push(reason),
            }
        }
        tracing::info!(batch = id, merged, lost = ?lost, unstarted = ?unstarted, "work: batch one thread done");
        if !unstarted.is_empty() {
            // D4: later parents stay `open`; the waiting card resumes by itself, ▶️ Resume runs the rest.
            let reason = match key {
                Some(p) => format!("waiting for key {p}"),
                None => "stopped by owner".to_owned(),
            };
            return self.stop_batch(id, &reason, thread).await;
        }
        if merged == 0 {
            let reason = lost
                .first()
                .cloned()
                .unwrap_or_else(|| "nothing committed".into());
            return self.stop_batch(id, &reason, thread).await;
        }
        let done = [approval::RUNNING, approval::STOPPING]
            .iter()
            .any(|from| self.store.batch_cas(id, from, approval::FINISHED, None));
        tracing::info!(batch = id, sprint = %batch.sprint_path, k = merged, n, stored = done, "work: batch done");
        self.repaint_batch(id).await;
        let Some(main) = self.main else { return };
        let link = thread.map(|t| format!(" · <#{t}>")).unwrap_or_default(); // silent-ok: None = no thread opened, no link shown
        let mut text = t!(
            th: format!("✅ {}: รวมเป็น merge เดียว {merged}/{n} การ์ด{link}", batch.sprint_name),
            en: format!("✅ {}: {merged}/{n} cards merged in one thread{link}", batch.sprint_name)
        );
        for reason in &lost {
            text.push_str(&t!(
                th: format!("\n⚠️ ไม่ได้ merge: {reason}"),
                en: format!("\n⚠️ Not merged: {reason}")
            ));
        }
        self.say(main, &text).await;
    }

    /// D4: `running|stopping -> paused` while a card waits for `provider`'s key; the next card
    /// is not started (it would fail the same way). [`Self::resume_paused`] continues it.
    async fn pause_batch(&self, id: i64, provider: &str) {
        let reason = provider.to_owned();
        let stored = [approval::RUNNING, approval::STOPPING].iter().any(|from| {
            self.store
                .batch_cas(id, from, approval::PAUSED, Some(reason.as_str()))
        });
        tracing::info!(batch = id, provider, stored, "work: batch paused");
        self.repaint_batch(id).await;
    }

    /// Stop = `running|stopping -> stopped` with `reason`, the summary repainted with ▶️ Resume and
    /// one main-channel line naming the card and its thread.
    async fn stop_batch(&self, id: i64, reason: &str, thread: Option<u64>) {
        let stored = [approval::RUNNING, approval::STOPPING].iter().any(|from| {
            self.store
                .batch_cas(id, from, approval::STOPPED, Some(reason))
        });
        let batch = self.store.batch(id);
        let (current, _) = batch.as_ref().map_or((None, 0), |b| self.batch_progress(b));
        tracing::info!(batch = id, approval = ?batch.as_ref().and_then(|b| b.current_approval), parent = ?current, reason, stored, "work: batch stop");
        self.repaint_batch(id).await;
        let Some(main) = self.main else { return };
        let sprint = batch.map(|b| b.sprint_name).unwrap_or_default(); // silent-ok: name only decorates the line
        let at = current.map(|p| format!(" WI #{p}")).unwrap_or_default(); // silent-ok: None = no card started yet, no id shown
        let link = thread.map(|t| format!(" · <#{t}>")).unwrap_or_default(); // silent-ok: None = the card opened no thread, no link shown
        self.say(
            main,
            &t!(
                th: format!("⏸ {sprint}: หยุดรันทั้งหมดที่{at} — {reason}{link}"),
                en: format!("⏸ {sprint}: run all stopped at{at} — {reason}{link}")
            ),
        )
        .await;
    }

    /// The parent title the ✏️ modal prefills: the cached one, else AzDO's.
    async fn approval_title(&self, row: &Approval) -> String {
        let cached = self
            .approval_titles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&row.id)
            .cloned();
        if let Some(title) = cached {
            return title;
        }
        match self.azdo.fetch_by_ids(&[row.parent_id]).await {
            Ok(items) => items
                .into_iter()
                .next()
                .map(|p| p.title)
                .unwrap_or_default(), // silent-ok: a missing parent prefills an empty title
            Err(e) => {
                tracing::warn!(approval = row.id, parent = row.parent_id, error = %e, next = "empty prefill", "work: approval title unreadable");
                String::new()
            }
        }
    }

    /// ✅ / ✏️ / ❌ on an approval card and the ✏️ modal submit (`saengharness:work:<verb>:<id>`).
    pub async fn click(self: &Arc<Self>, mut click: Click) {
        if let Some((verb, id)) = approval::parse_batch_custom_id(&click.custom_id) {
            return self.batch_click(click, verb, id).await;
        }
        let Some((verb, id)) = approval::parse_custom_id(&click.custom_id) else {
            tracing::warn!(custom_id = %click.custom_id, reason = "bad id", "work: approval clicked");
            if let Err(e) = self.queue.out().defer_update(&click.interaction).await {
                tracing::warn!(error = %e, "work: click ack failed");
            }
            return;
        };
        let Some(row) = self.store.approval(id) else {
            tracing::info!(approval = id, verb = ?verb, outcome = "missing", "work: approval clicked");
            if let Err(e) = self.queue.out().defer_update(&click.interaction).await {
                tracing::warn!(error = %e, "work: click ack failed");
            }
            return;
        };
        let won = row.status == approval::OPEN
            && match verb {
                Verb::Approve => self
                    .store
                    .approval_cas(id, approval::OPEN, approval::APPROVED),
                Verb::Reject => self
                    .store
                    .approval_cas(id, approval::OPEN, approval::REJECTED),
                Verb::Edit | Verb::Submit => true,
            };
        tracing::info!(approval = id, verb = ?verb, outcome = if won { "won" } else { "already" }, "work: approval clicked");
        if !won {
            // Superseded, answered, or a lost race: show what the row says now.
            let now = self.store.approval(id).unwrap_or(row);
            let mut edit = approval::repaint(&now.status, &now);
            if let Some(text) = edit.content.as_mut() {
                text.push_str(
                    t!(th: "\nℹ️ ตอบการ์ดนี้ไปแล้ว", en: "\nℹ️ This card was already answered"),
                );
            }
            self.queue.respond_edit(&mut click.interaction, edit).await;
            return;
        }
        match verb {
            Verb::Edit => {
                let title = self.approval_title(&row).await;
                // The modal answers the interaction itself: no defer first.
                if let Err(e) = self
                    .queue
                    .out()
                    .modal(&click.interaction, &approval::modal(&row, &title))
                    .await
                {
                    tracing::warn!(approval = id, error = %e, "work: approval modal not opened");
                }
            }
            Verb::Submit => {
                // D3 (W1 review): ack first; the title compare below may read AzDO (cache miss
                // after a restart) and Discord drops an interaction left 3 s unanswered.
                match self.queue.out().defer_update(&click.interaction).await {
                    Ok(()) => click.interaction.acknowledged = true,
                    Err(e) => {
                        tracing::warn!(approval = id, error = %e, next = "editing anyway", "work: click ack failed")
                    }
                }
                let field = |n: usize| {
                    click
                        .values
                        .get(n)
                        .map(|v| v.trim().to_owned())
                        .filter(|v| !v.is_empty())
                };
                let parent_title = self.approval_title(&row).await;
                let title = field(0).filter(|t| *t != parent_title.trim());
                let instructions = field(1);
                if let Err(e) =
                    self.store
                        .set_approval_edit(id, title.as_deref(), instructions.as_deref())
                {
                    tracing::error!(approval = id, error = %e, next = "card left as it was", "work: approval row write failed");
                }
                let stored = self.store.approval(id).unwrap_or(row);
                tracing::info!(
                    approval = id,
                    title_changed = stored.title.is_some(),
                    instructions_chars = stored
                        .instructions
                        .as_deref()
                        .map_or(0, |t| t.chars().count()),
                    "work: approval edited"
                );
                let edit = approval::repaint(approval::OPEN, &stored);
                self.queue.respond_edit(&mut click.interaction, edit).await;
            }
            Verb::Reject => {
                let edit = approval::repaint(approval::REJECTED, &row);
                self.queue.respond_edit(&mut click.interaction, edit).await;
            }
            Verb::Approve => {
                let edit = approval::repaint(approval::APPROVED, &row);
                self.queue.respond_edit(&mut click.interaction, edit).await;
                let me = self.clone();
                self.spawn(async move {
                    me.run_approval(row, false).await;
                });
            }
        }
    }

    /// Repaints the posted approval card as `status`; a card never posted is left alone.
    async fn repaint_card(&self, row: &Approval, status: &str) {
        let card = row.channel_id.zip(row.message_id).and_then(|(c, m)| {
            Some(MessageRef {
                channel: Id::new_checked(c)?,
                message: Id::new_checked(m)?,
            })
        });
        if let Some(card) = card
            && let Err(e) = self
                .queue
                .out()
                .edit(card, &approval::repaint(status, row))
                .await
        {
            tracing::warn!(approval = row.id, status, error = %e, "work: approval card not repainted");
        }
    }

    /// ✅ (G4): waits for the poll lock, re-reads the parent and its children, restarts the rows
    /// of the children that are not Done in the group and runs them as one group run.
    async fn run_approval(&self, row: Approval, bug_only: bool) -> Ran {
        let _guard = self.poll_lock.lock().await;
        // Held as long as poll_lock: update swap / idle restart wait (WI-403794, 2026-12-11).
        let _busy = common::busy::hold("work-card");
        // approval_run logs and repaints every skip itself
        match self.approval_run(&row, true, bug_only).await {
            Ok(p) => {
                self.run_group(&p.parent, &p.comments, p.targets, None, p.edit, p.synced)
                    .await;
                Ran::Done(p.rest)
            }
            Err(ApprovalSkip::NoBug) => Ran::NoBug,
            Err(_) => Ran::Skipped, // silent-ok: approval_run logged and repainted the skip
        }
    }

    /// Design D2: a Bug-only run left `rest` on the card: it is `open` again with only those
    /// children and its card repainted.
    async fn reopen_with_rest(&self, row: &Approval, rest: &[i64]) {
        if rest.is_empty() {
            return;
        }
        let stored = self.store.approval_reopen(row.id, rest);
        tracing::info!(approval = row.id, parent = row.parent_id, rest = ?rest, stored, "work: batch card reopened with the non-bug children");
        if stored && let Some(now) = self.store.approval(row.id) {
            self.repaint_card(&now, approval::OPEN).await;
        }
    }

    /// The read half of an approved card (caller holds `poll_lock`; the row is `approved`):
    /// parent + not-Done children from AzDO, rows restarted in the group, comments and the
    /// owner's edit. `sync` runs the workspace sync first (G4 step 1); the sprint one-thread run
    /// syncs once itself. Err = nothing to run, the card is already repainted: `Reopened` (read
    /// failed, `open` again) or `Empty` (every child Done).
    async fn approval_run(
        &self,
        row: &Approval,
        sync: bool,
        bug_only: bool,
    ) -> Result<Prepared, ApprovalSkip> {
        let mut ids = vec![row.parent_id];
        ids.extend(row.child_ids.iter().copied());
        let read = match self.azdo.fetch_by_ids(&ids).await {
            Ok(items) => items
                .iter()
                .find(|i| i.id == row.parent_id)
                .cloned()
                .map(|p| (p, items))
                .ok_or_else(|| format!("WI #{} not returned", row.parent_id)),
            Err(e) => Err(e.to_string()),
        };
        let (parent, items) = match read {
            Ok(v) => v,
            Err(e) => {
                // D2 (W1 review): the card goes back to `open` so the owner can press ✅ again.
                let reopened = self
                    .store
                    .approval_cas(row.id, approval::APPROVED, approval::OPEN);
                tracing::error!(approval = row.id, parent = row.parent_id, error = %e, reopened, next = "nothing started; the card is open again for another ✅", "work: group start failed");
                if reopened {
                    let now = self.store.approval(row.id).unwrap_or(row.clone());
                    self.repaint_card(&now, approval::OPEN).await;
                }
                if let Some(main) = self.main {
                    self.say(main, &t!(
                        th: format!("❌ WI #{}: อ่าน Azure DevOps ไม่สำเร็จ — ยังไม่เริ่ม กด ✅ ใหม่ได้: {e}", row.parent_id),
                        en: format!("❌ WI #{}: could not read Azure DevOps — nothing started, press ✅ again: {e}", row.parent_id)
                    )).await;
                }
                return Err(ApprovalSkip::Reopened(e));
            }
        };
        let mut targets: Vec<WorkItem> = items
            .into_iter()
            .filter(|i| row.child_ids.contains(&i.id) && !state_closed(&self.cfg, i))
            .collect();
        targets.sort_by_key(|i| i.id);
        let mut rest: Vec<i64> = Vec::new();
        // A Bug parent is a bug card: Bug only runs all its children.
        if bug_only && !prompt::is_bug(&parent) {
            rest = targets
                .iter()
                .filter(|i| !prompt::is_bug(i))
                .map(|i| i.id)
                .collect();
            targets.retain(prompt::is_bug);
            if targets.is_empty() && !rest.is_empty() {
                let reopened = self
                    .store
                    .approval_cas(row.id, approval::APPROVED, approval::OPEN);
                tracing::info!(
                    approval = row.id,
                    parent = row.parent_id,
                    reason = "no bug child",
                    reopened,
                    "work: batch card skipped"
                );
                if reopened {
                    self.repaint_card(row, approval::OPEN).await;
                }
                return Err(ApprovalSkip::NoBug);
            }
        }
        if targets.is_empty() {
            // Terminal: a later click repaints this text from the stored status.
            let stored = self
                .store
                .approval_cas(row.id, approval::APPROVED, approval::EMPTY);
            tracing::info!(
                approval = row.id,
                parent = row.parent_id,
                reason = "every child is Done",
                stored,
                "work: group start"
            );
            self.repaint_card(row, approval::EMPTY).await;
            return Err(ApprovalSkip::Empty);
        }
        // G4: step 1 workspace sync, then step 2 the row restarts.
        let synced = if sync {
            Some(self.sync_workspace(row.parent_id).await)
        } else {
            None
        };
        for item in &targets {
            self.restart_row(item, row.parent_id);
        }
        let parent_comments = self.comments_of(parent.id).await;
        let mut run: Vec<Target> = Vec::new();
        for item in targets {
            let comments = if item.id == parent.id {
                parent_comments.clone()
            } else {
                self.comments_of(item.id).await
            };
            run.push(Target {
                item,
                comments,
                attempts: 0,
            });
        }
        let edit = GroupEdit {
            approval: row.id,
            title: row.title.clone(),
            instructions: row.instructions.clone(),
        };
        Ok(Prepared {
            parent,
            comments: parent_comments,
            targets: run,
            edit,
            synced,
            rest,
        })
    }

    /// A later round of a group (Impediment fix, owner answer): reads the parent `group` (the
    /// approval's parent id), its comments and the owner's stored edit, then runs `targets`.
    async fn rerun_group(&self, group: i64, targets: Vec<Target>, answer: Option<String>) {
        let ids: Vec<i64> = targets.iter().map(|t| t.item.id).collect();
        let solo = targets.iter().find(|t| t.item.id == group).cloned();
        let parent = match solo.as_ref() {
            Some(t) => Some(t.item.clone()),
            None => match self.azdo.fetch_by_ids(&[group]).await {
                Ok(items) => items.into_iter().next(),
                Err(e) => {
                    tracing::error!(parent = group, targets = ?ids, error = %e, next = "rows left as they are; the next poll retries", "work: group start failed");
                    return;
                }
            },
        };
        let Some(parent) = parent else {
            tracing::error!(parent = group, targets = ?ids, reason = "parent not returned", next = "rows left as they are; the next poll retries", "work: group start failed");
            return;
        };
        let parent_comments = match solo {
            Some(t) => t.comments,
            None => self.comments_of(group).await,
        };
        let edit = self
            .store
            .approved_for(group)
            .map(|a| GroupEdit {
                approval: a.id,
                title: a.title,
                instructions: a.instructions,
            })
            .unwrap_or_default(); // silent-ok: no approved row left (forgotten) = no owner edit
        self.run_group(&parent, &parent_comments, targets, answer, edit, None)
            .await;
    }

    /// `!work [help|status|now|on|off|sync|deploy <id>]`; bare `!work` and any unknown word = help.
    pub async fn handle_command(self: &Arc<Self>, channel: Id<ChannelMarker>, arg: &str) {
        let ch = channel.get();
        let action = arg.split_whitespace().next().unwrap_or("").to_lowercase();
        tracing::info!(channel = ch, action = %action, "work: command");
        match action.as_str() {
            "status" => {
                let text = self.status_text();
                self.say(ch, &text).await;
            }
            "on" => {
                self.set_poll(true);
                self.say(
                    ch,
                    t!(th: "✅ เปิด poll Azure DevOps แล้ว", en: "✅ Azure DevOps polling turned on"),
                )
                .await;
            }
            "off" => {
                self.set_poll(false);
                self.say(
                    ch,
                    t!(
                        th: "🚫 ปิด poll แล้ว — เปิดใหม่ด้วย `!work on`",
                        en: "🚫 Polling turned off — turn it back on with `!work on`"
                    ),
                )
                .await;
            }
            "now" => {
                self.say(
                    ch,
                    t!(th: "🔄 poll Azure DevOps...", en: "🔄 Polling Azure DevOps..."),
                )
                .await;
                let me = self.clone();
                self.spawn(async move {
                    let summary = me.post_approvals().await;
                    me.say(ch, &summary).await;
                });
            }
            "deploy" => {
                let rest = arg.split_whitespace().nth(1).unwrap_or("");
                if rest.is_empty() || rest.eq_ignore_ascii_case("last") {
                    let text = match self.redeploy_latest().await {
                        Ok(text) => text,
                        Err(why) => format!("❌ {why}"),
                    };
                    self.say(ch, &text).await;
                    return;
                }
                match self.rearm_deploy(rest) {
                    Ok(ids) => {
                        let list = ids
                            .iter()
                            .map(|c| format!("WI #{c}"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        self.say(
                            ch,
                            &t!(
                                th: format!("🚀 ตรวจ CI ใหม่: {list}"),
                                en: format!("🚀 Checking CI again: {list}")
                            ),
                        )
                        .await;
                        let me = self.clone();
                        self.spawn(async move { me.deploy_tick().await });
                    }
                    Err(why) => {
                        tracing::warn!(channel = ch, arg = %rest, reason = %why, "work: deploy re-arm refused");
                        self.say(ch, &format!("❌ {why}")).await;
                    }
                }
            }
            "sync" => {
                if let Some(key) = self.board.get().and_then(|(sync, _)| sync.missing()) {
                    tracing::warn!(
                        key,
                        next = "no HTTP call",
                        "work-board: sync not configured"
                    );
                    self.say(
                        ch,
                        &t!(
                            th: format!("❌ sync ไม่สำเร็จ: ยังไม่ได้ตั้ง `{key}`"),
                            en: format!("❌ sync failed: `{key}` is not set")
                        ),
                    )
                    .await;
                    return;
                }
                if self.board.get().is_some_and(|(sync, _)| sync.busy()) {
                    self.say(
                        ch,
                        t!(th: "⏳ sync กำลังทำอยู่", en: "⏳ a sync is already running"),
                    )
                    .await;
                    return;
                }
                self.say(
                    ch,
                    t!(th: "🔄 sync Azure Boards...", en: "🔄 Syncing Azure Boards..."),
                )
                .await;
                let me = self.clone();
                self.spawn(async move {
                    let summary = me.sync_board().await;
                    me.say(ch, &summary).await;
                });
            }
            _ => {
                self.say(ch, &help(&self.cfg)).await;
            }
        }
    }
}
