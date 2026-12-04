//! Owner gates: a durable "waiting on the owner" question per thread.
//! A reply ending in a `SAENGHARNESS_GATE {json}` line, or a harness `ask_user` batch, parks the
//! thread; the owner's next message (or a card button, M6.2) resolves it and the next turn gets
//! a resume block. Rows live in bot.db table `gates`, keyed by repo. Doc: docs/gate.md.

use common::clock::secs_i64 as now;
use common::store::Db;
use std::collections::BTreeSet;
use std::future::Future;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use memory::curated::{MarkerAt, json_object_after, take_markers};
use regex::Regex;
use rusqlite::{Connection, Row, params};
use serde_json::Value;

pub const MARKER: &str = "SAENGHARNESS_GATE";
pub const QUESTION_MAX_CHARS: usize = 1000;
pub const RESUME_MAX_CHARS: usize = 300;
pub const OPTIONS_MAX: usize = 20;
pub const OPTION_MAX_CHARS: usize = 4096;
/// Closed (resolved / superseded / closed) gates kept per repo; open ones are never pruned.
pub const KEEP_CLOSED: usize = 20;
const KIND_MAX_CHARS: usize = 40;

/// The marker contract every repo-bound turn carries (M6.3 joins it into the injected block).
pub const GATE_CONTRACT: &str = "[Gate marker]
When you need a decision only the owner can make (a choice between designs,
permission for something risky, missing information), stop and end your
reply with one line instead of guessing or asking in prose:
SAENGHARNESS_GATE {\"question\": \"one clear question\", \"options\": [\"A\", \"B\"], \"resume_when\": \"what the answer unlocks\"}
Write the question, the options and resume_when in the same language you use to reply to the owner; only the JSON keys stay in English. Keep each option a complete answer: the card shows it in full and the button shows only its letter.
The bot parks this thread and shows the owner a card; nothing runs until the
owner answers. Their answer arrives at the top of your next turn.";

pub const SCHEMA: &str = "CREATE TABLE gates (
    repo_key TEXT NOT NULL,
    num INTEGER NOT NULL,
    channel_id INTEGER NOT NULL,
    question TEXT NOT NULL,
    options TEXT NOT NULL,
    resume_when TEXT NOT NULL,
    status TEXT NOT NULL,
    answer TEXT,
    kind TEXT NOT NULL,
    message_id INTEGER,
    reminded_at INTEGER,
    created_at INTEGER NOT NULL,
    resolved_at INTEGER,
    PRIMARY KEY (repo_key, num)
);";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Open,
    Resolved,
    Superseded,
    Closed,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Open => "open",
            Status::Resolved => "resolved",
            Status::Superseded => "superseded",
            Status::Closed => "closed",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "open" => Status::Open,
            "resolved" => Status::Resolved,
            "superseded" => Status::Superseded,
            "closed" => Status::Closed,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gate {
    /// `g<n>`, counting up per repo, never reused.
    pub id: String,
    pub repo_key: String,
    pub channel_id: u64,
    pub question: String,
    pub options: Vec<String>,
    pub resume_when: String,
    pub status: Status,
    pub answer: Option<String>,
    /// `""` for an ordinary gate; `"budget"` = the bot acts on the answer (M7 wires it).
    pub kind: String,
    /// The card message (M6.2).
    pub message_id: Option<u64>,
    /// The one stale-gate ping (M6.2).
    pub reminded_at: Option<i64>,
    pub created_at: i64,
    pub resolved_at: Option<i64>,
}

#[derive(Debug, thiserror::Error)]
pub enum GateError {
    #[error("repo_key is required")]
    NoRepo,
    #[error("question is required")]
    NoQuestion,
    #[error("gate store: {0}")]
    Db(#[from] rusqlite::Error),
}

/// `str(text).strip()[:limit].strip()`.
fn clean(text: &str, limit: usize) -> String {
    common::text::clip_chars(text.trim(), limit)
        .trim()
        .to_owned()
}

fn num_of(gate_id: &str) -> Option<i64> {
    gate_id.strip_prefix('g')?.parse().ok()
}

const COLUMNS: &str = "repo_key, num, channel_id, question, options, resume_when, status, answer, \
                       kind, message_id, reminded_at, created_at, resolved_at";

/// A row, or `None` when it does not decode (bad options JSON, unknown status): a damaged row
/// reads as no gate.
fn decode(row: &Row) -> rusqlite::Result<Option<Gate>> {
    let repo_key: String = row.get(0)?;
    let num: i64 = row.get(1)?;
    let options: String = row.get(4)?;
    let status: String = row.get(6)?;
    let (Ok(options), Some(status)) = (
        serde_json::from_str::<Vec<String>>(&options),
        Status::parse(&status),
    ) else {
        tracing::warn!(repo = %repo_key, gate = num, reason = "options or status unreadable", "gate: row skipped");
        return Ok(None);
    };
    Ok(Some(Gate {
        id: format!("g{num}"),
        repo_key,
        channel_id: row.get::<_, i64>(2)? as u64,
        question: row.get(3)?,
        options,
        resume_when: row.get(5)?,
        status,
        answer: row.get(7)?,
        kind: row.get(8)?,
        message_id: row.get::<_, Option<i64>>(9)?.map(|m| m as u64),
        reminded_at: row.get(10)?,
        created_at: row.get(11)?,
        resolved_at: row.get(12)?,
    }))
}

/// Called with every resolved gate whose `kind` is set (the budget answer, M7; the orchestrator
/// design gate). Each hook checks `gate.kind` itself.
pub type AnswerHook = Arc<dyn Fn(&Gate) + Send + Sync>;

/// The `gates` table. Every method on a damaged / failing DB logs a WARN and reads as "no gate".
pub struct GateStore {
    db: Db,
    on_answer: Mutex<Vec<AnswerHook>>,
}

impl GateStore {
    /// `conn` must carry [`crate::MIGRATIONS`].
    pub fn new(conn: Connection) -> Self {
        Self {
            db: Db::new(conn),
            on_answer: Mutex::new(Vec::new()),
        }
    }

    /// Add a hook [`Self::resolve`] calls for a gate with a `kind` (every hook sees every such
    /// gate, in install order).
    pub fn set_answer_hook(&self, hook: AnswerHook) {
        self.on_answer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(hook);
    }

    fn query(&self, filter: &str, args: impl rusqlite::Params) -> Vec<Gate> {
        let conn = self.db.conn();
        let sql = format!("SELECT {COLUMNS} FROM gates WHERE {filter} ORDER BY repo_key, num");
        let rows = conn.prepare(&sql).and_then(|mut stmt| {
            stmt.query_map(args, decode)?
                .collect::<rusqlite::Result<Vec<_>>>()
        });
        match rows {
            Ok(rows) => rows.into_iter().flatten().collect(),
            Err(error) => {
                tracing::warn!(%error, "gate: read failed");
                Vec::new()
            }
        }
    }

    /// Keep every open gate plus the latest [`KEEP_CLOSED`] closed ones of `repo_key`.
    fn prune(conn: &Connection, repo_key: &str) -> rusqlite::Result<()> {
        let dropped = conn.execute(
            "DELETE FROM gates WHERE repo_key = ?1 AND status != 'open' AND num NOT IN (
                SELECT num FROM gates WHERE repo_key = ?1 AND status != 'open'
                ORDER BY num DESC LIMIT ?2)",
            params![repo_key, KEEP_CLOSED as i64],
        )?;
        if dropped > 0 {
            tracing::info!(repo = %repo_key, count = dropped, "gate: closed gates pruned");
        }
        Ok(())
    }

    /// Park `channel` on a question; supersedes that thread's open gate on the repo.
    pub fn open(
        &self,
        repo_key: &str,
        channel: u64,
        question: &str,
        options: &[String],
        resume_when: &str,
        kind: &str,
    ) -> Result<Gate, GateError> {
        if repo_key.is_empty() {
            return Err(GateError::NoRepo);
        }
        let question = clean(question, QUESTION_MAX_CHARS);
        if question.is_empty() {
            return Err(GateError::NoQuestion);
        }
        let mut cleaned: Vec<String> = Vec::new();
        for option in options {
            let option = clean(option, OPTION_MAX_CHARS);
            if !option.is_empty() && !cleaned.contains(&option) && cleaned.len() < OPTIONS_MAX {
                cleaned.push(option);
            }
        }
        let resume_when = clean(resume_when, RESUME_MAX_CHARS);
        let kind = clean(kind, KIND_MAX_CHARS);
        let at = now();
        let mut conn = self.db.conn();
        let tx = conn.transaction()?;
        let superseded = tx.execute(
            "UPDATE gates SET status = 'superseded', resolved_at = ?3
             WHERE repo_key = ?1 AND channel_id = ?2 AND status = 'open'",
            params![repo_key, channel as i64, at],
        )?;
        let num: i64 = tx.query_row(
            "SELECT COALESCE(MAX(num), 0) + 1 FROM gates WHERE repo_key = ?1",
            [repo_key],
            |r| r.get(0),
        )?;
        let options_json = serde_json::to_string(&cleaned).unwrap_or_else(|_| "[]".into());
        tx.execute(
            "INSERT INTO gates (repo_key, num, channel_id, question, options, resume_when, status,
                                kind, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'open', ?7, ?8)",
            params![
                repo_key,
                num,
                channel as i64,
                question,
                options_json,
                resume_when,
                kind,
                at
            ],
        )?;
        Self::prune(&tx, repo_key)?;
        tx.commit()?;
        tracing::info!(
            repo = %repo_key,
            channel,
            gate = %format!("g{num}"),
            options = cleaned.len(),
            kind = %kind,
            superseded,
            "gate: opened"
        );
        Ok(Gate {
            id: format!("g{num}"),
            repo_key: repo_key.to_owned(),
            channel_id: channel,
            question,
            options: cleaned,
            resume_when,
            status: Status::Open,
            answer: None,
            kind,
            message_id: None,
            reminded_at: None,
            created_at: at,
            resolved_at: None,
        })
    }

    /// Record the owner's answer. `None` when the gate is not open (already answered,
    /// superseded, unknown) or the answer is blank, so a button racing a reply resolves once.
    pub fn resolve(&self, repo_key: &str, gate_id: &str, answer: &str) -> Option<Gate> {
        let answer = clean(answer, QUESTION_MAX_CHARS);
        let num = num_of(gate_id)?;
        if repo_key.is_empty() || answer.is_empty() {
            tracing::info!(repo = %repo_key, gate = %gate_id, reason = "blank answer or no repo", "gate: resolve skipped");
            return None;
        }
        let done = {
            let conn = self.db.conn();
            let changed = conn
                .execute(
                    "UPDATE gates SET status = 'resolved', answer = ?3, resolved_at = ?4
                     WHERE repo_key = ?1 AND num = ?2 AND status = 'open'",
                    params![repo_key, num, answer, now()],
                )
                .and_then(|n| Self::prune(&conn, repo_key).map(|_| n));
            match changed {
                Ok(0) => {
                    tracing::info!(repo = %repo_key, gate = %gate_id, reason = "not open", "gate: resolve skipped");
                    return None;
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(repo = %repo_key, gate = %gate_id, %error, "gate: resolve failed");
                    return None;
                }
            }
            drop(conn);
            self.query("repo_key = ?1 AND num = ?2", params![repo_key, num])
                .pop()?
        };
        tracing::info!(repo = %repo_key, channel = done.channel_id, gate = %gate_id, kind = %done.kind, "gate: resolved");
        if !done.kind.is_empty() {
            let hooks = self
                .on_answer
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if hooks.is_empty() {
                tracing::warn!(gate = %gate_id, kind = %done.kind, reason = "no answer hook", "gate: kind answer skipped");
            }
            for hook in hooks {
                hook(&done);
            }
        }
        Some(done)
    }

    /// Remember the card message of a gate (M6.2).
    pub fn set_message(&self, repo_key: &str, gate_id: &str, message_id: u64) {
        let Some(num) = num_of(gate_id) else { return };
        if let Err(error) = self.db.conn().execute(
            "UPDATE gates SET message_id = ?3 WHERE repo_key = ?1 AND num = ?2",
            params![repo_key, num, message_id as i64],
        ) {
            tracing::warn!(repo = %repo_key, gate = %gate_id, %error, "gate: card message not saved");
        }
    }

    /// Every kept gate of the repo, oldest first.
    pub fn all(&self, repo_key: &str) -> Vec<Gate> {
        self.query("repo_key = ?1", [repo_key])
    }

    pub fn open_gates(&self, repo_key: &str) -> Vec<Gate> {
        self.query("repo_key = ?1 AND status = 'open'", [repo_key])
    }

    pub fn get_open(&self, repo_key: &str, channel: u64) -> Option<Gate> {
        self.query(
            "repo_key = ?1 AND channel_id = ?2 AND status = 'open'",
            params![repo_key, channel as i64],
        )
        .into_iter()
        .next()
    }

    /// Every open gate on every repo (dashboard, startup card registration, sweep).
    pub fn open_everywhere(&self) -> Vec<Gate> {
        self.query("status = 'open'", [])
    }

    /// Gate `gate_id` of the repo, any status.
    pub fn find(&self, repo_key: &str, gate_id: &str) -> Option<Gate> {
        let num = num_of(gate_id)?;
        self.query("repo_key = ?1 AND num = ?2", params![repo_key, num])
            .pop()
    }

    /// Every gate numbered `gate_id`, one per repo that has it (a card click names the repo
    /// only by its slug).
    pub fn with_id(&self, gate_id: &str) -> Vec<Gate> {
        let Some(num) = num_of(gate_id) else {
            return Vec::new();
        };
        self.query("num = ?1", [num])
    }

    /// Open gates parked at least `hours` and never reminded (`_due_gate_reminders`); `hours`
    /// <= 0 = the reminder is off. Read-only: the caller sends, then [`Self::mark_reminded`].
    pub fn due_reminders(&self, hours: i64, now: i64) -> Vec<Gate> {
        if hours <= 0 {
            return Vec::new();
        }
        self.query(
            "status = 'open' AND reminded_at IS NULL AND created_at <= ?1",
            [now - hours * 3600],
        )
    }

    /// The one-ping guard, in bot.db so a restart cannot re-ping; `false` when the gate is not
    /// open.
    pub fn mark_reminded(&self, repo_key: &str, gate_id: &str, now: i64) -> bool {
        let Some(num) = num_of(gate_id) else {
            return false;
        };
        match self.db.conn().execute(
            "UPDATE gates SET reminded_at = ?3 WHERE repo_key = ?1 AND num = ?2 AND status = 'open'",
            params![repo_key, num, now],
        ) {
            Ok(changed) => changed > 0,
            Err(error) => {
                tracing::warn!(repo = %repo_key, gate = %gate_id, %error, "gate: reminder not marked");
                false
            }
        }
    }

    /// Close every open gate of a thread that is gone (deleted, archived, locked) on any repo.
    /// Not an answer: no resolve, so a budget gate's answer effect never fires.
    pub fn close_for_thread(&self, channel: u64) -> usize {
        let keys: BTreeSet<String> = self
            .query("channel_id = ?1 AND status = 'open'", [channel as i64])
            .into_iter()
            .map(|g| g.repo_key)
            .collect();
        let conn = self.db.conn();
        let closed = conn
            .execute(
                "UPDATE gates SET status = 'closed', resolved_at = ?2
                 WHERE channel_id = ?1 AND status = 'open'",
                params![channel as i64, now()],
            )
            .and_then(|n| {
                keys.iter()
                    .try_for_each(|key| Self::prune(&conn, key))
                    .map(|_| n)
            });
        match closed {
            Ok(0) => 0,
            Ok(n) => {
                tracing::info!(channel, count = n, "gate: closed for gone thread");
                n
            }
            Err(error) => {
                tracing::warn!(channel, %error, "gate: close for thread failed");
                0
            }
        }
    }

    /// Strip every marker line and open a gate from the FIRST valid one; `repo_key == ""` = no
    /// repo. Text without a marker comes back untouched.
    pub fn apply_markers(
        &self,
        text: &str,
        repo_key: &str,
        channel: u64,
    ) -> (String, Option<Gate>) {
        let (clean_text, payloads) = take_markers(text, MARKER, MarkerAt::Anywhere);
        if payloads.is_empty() {
            return (clean_text, None);
        }
        if repo_key.is_empty() {
            tracing::warn!(
                channel,
                reason = "thread has no repo",
                "gate: marker ignored"
            );
            return (clean_text, None);
        }
        for payload in payloads {
            let Some(data) = json_object_after(payload) else {
                continue;
            };
            let Some(question) = data
                .get("question")
                .and_then(Value::as_str)
                .filter(|q| !q.trim().is_empty())
            else {
                continue;
            };
            let options: Vec<String> = match data.get("options") {
                Some(Value::Array(items)) => items
                    .iter()
                    .filter_map(|o| match o {
                        Value::String(s) => Some(s.clone()),
                        Value::Number(n) if n.is_i64() || n.is_u64() => Some(n.to_string()),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            // silent-ok: Option JSON field; absent text field reads as empty
            let text_field = |key: &str| data.get(key).and_then(Value::as_str).unwrap_or_default();
            let opened = self.open(
                repo_key,
                channel,
                question,
                &options,
                text_field("resume_when"),
                text_field("kind"),
            );
            return match opened {
                Ok(gate) => (clean_text, Some(gate)),
                Err(error) => {
                    tracing::warn!(repo = %repo_key, channel, %error, "gate: marker ignored");
                    (clean_text, None)
                }
            };
        }
        tracing::warn!(repo = %repo_key, channel, reason = "no marker with a question", "gate: marker ignored");
        (clean_text, None)
    }

    /// A harness `ask_user` batch becomes a gate (first question with text; option objects or
    /// plain values). An option keeps its `description` next to its label (`label (description)`,
    /// the ask card's own text: owner report 2026-11-11, a card showed bare `A`/`B`/`C`). `None`
    /// without a repo or a question: the caller keeps the ask card.
    pub fn from_ask_events(&self, repo_key: &str, channel: u64, events: &[Value]) -> Option<Gate> {
        if repo_key.is_empty() {
            return None;
        }
        let questions = events
            .iter()
            .filter_map(|e| e.get("questions").and_then(Value::as_array))
            .flatten();
        for question in questions {
            let Some(text) = question.get("question").filter(|q| truthy(q)).map(plain) else {
                continue;
            };
            if text.trim().is_empty() {
                continue;
            }
            let options: Vec<String> = question
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|o| {
                    let (value, description) = match o.as_object() {
                        Some(object) => (object.get("label")?, object.get("description")),
                        None => (o, None),
                    };
                    if !truthy(value) {
                        return None;
                    }
                    let label = plain(value);
                    let description = description.map(plain).unwrap_or_default(); // silent-ok: no option description = the bare label, the ask card's own rule
                    let description = description.trim();
                    Some(if description.is_empty() {
                        label
                    } else {
                        format!("{label} ({description})")
                    })
                })
                .collect();
            return match self.open(repo_key, channel, &text, &options, "", "") {
                Ok(gate) => Some(gate),
                Err(error) => {
                    tracing::warn!(repo = %repo_key, channel, %error, "gate: ask_user not parked");
                    None
                }
            };
        }
        None
    }

    /// An owner message in a parked thread answers its gate: resolve it and prefix the resume
    /// block. Anything else passes through unchanged. (M6.2 wires the dispatch call.)
    pub fn resume_prompt_for_reply(&self, repo_key: &str, channel: u64, text: &str) -> String {
        if repo_key.is_empty() || text.trim().is_empty() {
            return text.to_owned();
        }
        let Some(gate) = self.get_open(repo_key, channel) else {
            return text.to_owned();
        };
        match self.resolve(repo_key, &gate.id, text) {
            Some(done) => format!("{}\n\n{text}", resume_block(&done, text)),
            None => text.to_owned(),
        }
    }

    /// A card button's answer: resolve, then the next turn's prompt; `None` when already answered.
    pub fn resolve_and_prompt(
        &self,
        repo_key: &str,
        gate_id: &str,
        answer: &str,
    ) -> Option<String> {
        let done = self.resolve(repo_key, gate_id, answer)?;
        Some(format!("{}\n\n{answer}", resume_block(&done, answer)))
    }

    pub fn has_open(&self, repo_key: &str, channel: u64) -> bool {
        !repo_key.is_empty() && self.get_open(repo_key, channel).is_some()
    }

    /// Open gates on this repo as English prompt text; `None` when none. Other threads' gates
    /// are listed too, so no thread decides them.
    pub fn gates_block(&self, repo_key: &str, channel: Option<u64>) -> Option<String> {
        if repo_key.is_empty() {
            return None;
        }
        let gates = self.open_gates(repo_key);
        if gates.is_empty() {
            return None;
        }
        let mut lines = vec!["[Waiting on the owner — do not decide these yourself]".to_owned()];
        for gate in gates {
            let place = if Some(gate.channel_id) == channel {
                "this thread"
            } else {
                "another thread"
            };
            let options = if gate.options.is_empty() {
                String::new()
            } else {
                format!(" (options: {})", gate.options.join(", "))
            };
            lines.push(format!(
                "- {} ({place}): {}{options}",
                gate.id, gate.question
            ));
        }
        Some(lines.join("\n"))
    }
}

/// Whether a JSON value is non-empty: false for null, false, 0, "", `[]` and `{}`.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `str(value)` for a JSON value: strings bare, everything else as JSON text.
fn plain(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// The repo key of a thread's bound folder; `""` without one. Calls git: run off the runtime.
pub fn repo_key(repo_path: Option<&str>) -> String {
    match repo_path {
        Some(path) if !path.is_empty() => common::repo_identity::global().resolve(path).repo_key,
        _ => String::new(),
    }
}

/// First line of [`resume_block`].
pub const RESUME_HEADER: &str =
    "[Gate resolved — you parked this thread on a question and the owner has answered]";
/// Last line of [`resume_block`]: a rollover seed lifts the block up to here
/// (`claude::run::seed_then_prompt`).
pub const RESUME_END: &str = "Continue from where you stopped. Do not ask this question again.";

/// What the next turn is told about the gate it resumes from (English).
pub fn resume_block(gate: &Gate, answer: &str) -> String {
    let mut lines = vec![
        RESUME_HEADER.to_owned(),
        format!("Question: {}", gate.question),
        format!("Owner answer: {answer}"),
    ];
    if !gate.resume_when.is_empty() {
        lines.push(format!("Resume condition: {}", gate.resume_when));
    }
    lines.push(RESUME_END.to_owned());
    lines.join("\n")
}

/// The owner text the rule hook judges (R4 commit, R5 push, R6 suite) for a turn's prompt: a
/// gate-resumed prompt gives every line from `Question:` through `Owner answer:` plus the owner
/// text after the block (the card approval names the action through its question); the header,
/// `Resume condition:` and closing line are dropped. Any other prompt comes back unchanged.
pub fn owner_text(prompt: &str) -> String {
    let Some(rest) = prompt.strip_prefix(RESUME_HEADER) else {
        return prompt.to_owned();
    };
    let (block, tail) = rest.split_once(RESUME_END).unwrap_or((rest, ""));
    // Question and answer may span lines: keep everything up to the `Resume condition:` line.
    let block = block.trim();
    let kept = block
        .rfind("\nResume condition: ")
        .map_or(block, |at| &block[..at]);
    let tail = tail.trim();
    if tail.is_empty() {
        kept.to_owned()
    } else {
        format!("{kept}\n\n{tail}")
    }
}

static OWN_LETTER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*\(?([A-Za-z])[).:]\s*").expect("letter regex"));

/// `option` minus its own leading letter ("A: x", "(B) y") when that is the letter the card
/// already shows at index `i`.
pub fn option_text(i: usize, option: &str) -> &str {
    let letter = (b'A' + (i % 26) as u8) as char;
    match OWN_LETTER.captures(option) {
        Some(c) if c[1].eq_ignore_ascii_case(&letter.to_string()) && c[0].len() < option.len() => {
            &option[c[0].len()..]
        }
        _ => option,
    }
}

/// Owner-facing text for a freshly opened gate; letters match the card's buttons.
pub fn gate_notice(gate: Option<&Gate>) -> Option<String> {
    let gate = gate?;
    let options: String = if gate.options.is_empty() {
        String::new()
    } else {
        let lines: String = gate
            .options
            .iter()
            .enumerate()
            .map(|(i, o)| {
                format!(
                    "\n{}. {}",
                    (b'A' + (i % 26) as u8) as char,
                    option_text(i, o)
                )
            })
            .collect();
        format!("\n{}:{lines}", crate::t!(th: "ตัวเลือก", en: "Options"))
    };
    Some(crate::t!(
        th: format!(
            "⏸ รอ owner ตอบ: {}{options}\nพิมพ์ตอบในเธรดนี้ได้เลย — งานจะทำต่อจากจุดนี้",
            gate.question
        ),
        en: format!(
            "⏸ Waiting for the owner: {}{options}\nJust type the answer in this thread — the work continues from here",
            gate.question
        )
    ))
}

/// One main-channel line per due gate, `None` when none. The full question:
/// the sender splits it, never cuts (owner rule).
pub fn remind_text(due: &[Gate], now: i64) -> Option<String> {
    if due.is_empty() {
        return None;
    }
    let lines: Vec<String> = due
        .iter()
        .map(|g| {
            let age_h = ((now - g.created_at) / 3600).max(1);
            crate::t!(
                th: format!(
                    "🔔 gate {} ({}) ค้างมา {age_h} ชม. — {}",
                    g.id, g.repo_key, g.question
                ),
                en: format!(
                    "🔔 gate {} ({}) open for {age_h} h — {}",
                    g.id, g.repo_key, g.question
                )
            )
        })
        .collect();
    Some(lines.join("\n"))
}

/// Startup sweep: close the gates of every thread `probe` reports gone (`Some(true)`: deleted,
/// archived, locked). `Some(false)` (open) and `None` (Discord blip) keep the gate. Returns how
/// many gates closed.
pub async fn sweep_gone<F, Fut>(store: &GateStore, probe: F) -> usize
where
    F: Fn(u64) -> Fut,
    Fut: Future<Output = Option<bool>>,
{
    let threads: BTreeSet<u64> = store
        .open_everywhere()
        .iter()
        .map(|g| g.channel_id)
        .collect();
    let mut closed = 0;
    for thread in threads {
        match probe(thread).await {
            Some(true) => closed += store.close_for_thread(thread),
            Some(false) => {}
            None => tracing::warn!(
                channel = thread,
                reason = "thread state unknown; gate kept",
                "gate: sweep skipped"
            ),
        }
    }
    tracing::info!(closed, "gate: startup sweep done");
    closed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate(question: &str, resume_when: &str) -> Gate {
        Gate {
            id: "g1".into(),
            repo_key: String::new(),
            channel_id: 1,
            question: question.into(),
            options: vec![],
            resume_when: resume_when.into(),
            status: Status::Resolved,
            answer: None,
            kind: String::new(),
            message_id: None,
            reminded_at: None,
            created_at: 0,
            resolved_at: None,
        }
    }

    /// Unattended-run D2: an approval given on the card grants the action its question names.
    #[test]
    fn owner_text_of_a_gate_resume_keeps_question_answer_and_owner_words() {
        let g = gate(
            "Run tsc, then commit and push the branch?",
            "after the build",
        );
        let prompt = format!("{}\n\napprove all", resume_block(&g, "approve all"));
        let text = owner_text(&prompt);
        assert_eq!(
            text,
            "Question: Run tsc, then commit and push the branch?\nOwner answer: approve all\n\napprove all"
        );
        assert!(common::rule_hook::asked_commit(&text), "{text}");
    }

    /// Reviewer W2/R1 D1: a word on a question's continuation line still grants its action.
    #[test]
    fn owner_text_keeps_every_line_of_a_multi_line_question() {
        let g = gate(
            "Two steps:\n1. run tsc\n2. commit the fix",
            "after the build",
        );
        let prompt = format!("{}\n\nyes", resume_block(&g, "approve all"));
        let text = owner_text(&prompt);
        assert_eq!(
            text,
            "Question: Two steps:\n1. run tsc\n2. commit the fix\nOwner answer: approve all\n\nyes"
        );
        assert!(common::rule_hook::asked_commit(&text), "{text}");
    }

    #[test]
    fn owner_text_of_a_plain_prompt_is_unchanged() {
        for p in ["fix the bug", "", "Question: x\nOwner answer: y"] {
            assert_eq!(owner_text(p), p);
        }
    }
}
