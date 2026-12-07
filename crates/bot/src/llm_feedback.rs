//! LLM self-feedback (owner 2026-11-21): no model call happens by itself, no per-day cap, no
//! config key. After a turn that did real work (the verify gate settled green, or the repo's
//! working tree changed since the turn's baseline) the bot posts a small card with one button;
//! pressing it — or typing `!feedback req` — asks the model, in that thread, what problems it hit
//! with its tools and rules and what would make its work faster.
//!
//! The reply's block is parsed tolerantly (any tag whose name holds `feedback`, any case, open and
//! close names may differ, a bare `[...]` array, a `{"items": …}` object, one object per line),
//! stored per repo (the same trimmed text once) and replaced by one confirmation line
//! (`📝 feedback: N ใหม่ · ทั้งหมด M`). The prompt itself is English only; every text the bot
//! posts to Discord follows the UI language. Doc: docs/llm-feedback.md.

use common::clock::secs_i64 as now;
use std::sync::LazyLock;

use regex::Regex;
use rusqlite::{Connection, params};

use crate::tag_block::{self, CODE_SPAN};
use serde_json::Value;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{ActionRow, Button, ButtonStyle};

use crate::cards::Cards;
use crate::out::{DeleteButton, Message};
use crate::t;

/// Owner 2026-11-27: the app version that stored the row (`crate::VERSION`); old rows `''`.
/// Appended at the end of [`crate::MIGRATIONS`]; [`SCHEMA`] stays as shipped.
pub const VERSION_SCHEMA: &str =
    "ALTER TABLE llm_feedback ADD COLUMN version TEXT NOT NULL DEFAULT '';";
/// Owner 2026-11-27: the agent id that answered (`Meta::role`); old rows `''`.
pub const ROLE_SCHEMA: &str = "ALTER TABLE llm_feedback ADD COLUMN role TEXT NOT NULL DEFAULT '';";
/// Owner 2026-12-03: the item's proposed fix; old rows `''`.
pub const FIX_SCHEMA: &str = "ALTER TABLE llm_feedback ADD COLUMN fix TEXT NOT NULL DEFAULT '';";

/// One bot migration step (appended to [`crate::MIGRATIONS`]).
pub const SCHEMA: &str = "CREATE TABLE llm_feedback (
    id INTEGER PRIMARY KEY,
    ts INTEGER,
    job_id TEXT,
    channel_id INTEGER,
    repo TEXT,
    backend TEXT,
    model TEXT,
    kind TEXT,
    text TEXT
);
CREATE INDEX llm_feedback_repo ON llm_feedback (repo);";

/// The card's one button; [`crate::router::Router`] answers it with [`ASK_PROMPT`].
pub const CUSTOM_ID: &str = "saengharness:feedback:ask";
/// The card's kind: the segment after `saengharness:`.
pub const KIND: &str = "feedback";
/// The turn the button and `!feedback req` send (English only: a prompt to a backend). Owner
/// 2026-11-22: the feedback is about the harness and the rules it gives, never about the codebase
/// the turn worked in.
pub const ASK_PROMPT: &str = "Review your execution from the start of this task until now. Report ONLY genuine blockers or high-cost friction you directly experienced with your harness, tools, or system rules:\n- `tool`: A tool failed, behaved unexpectedly, had misleading documentation/schema, or a critical capability was missing (forcing a painful workaround).\n- `rule`: A system instruction or guardrail blocked valid progress, contradicted another rule, or misled you into wasted steps.\n- `friction`: Harness/environment behavior that demonstrably wasted significant time, retries, or tokens.\n\nStrict Filtering Criteria:\n- Real & Experienced Only: Report ONLY issues that actually occurred during this run. Do NOT report hypothetical edge cases, minor nitpicks, or generic wishlists.\n- Concrete Impact: Every item must state what happened and how it slowed down or blocked your work.\n- Harness Only (Zero Codebase Leakage): Critique ONLY the agent harness, tools, and instructions. Never mention files, business logic, bugs, or test failures belonging to the target project/repository.\n- Empty by Default: Smooth runs require zero feedback. Returning an empty list is preferred over weak or speculative items.\n\nOutput ONLY a single XML block containing valid single-line JSON, with no text before or after it (max 5 items; omit `proposed_fix` if no clear fix exists):\n<llm_feedback>{\"items\":[{\"kind\":\"tool|rule|friction\",\"problem\":\"<1-3 concise sentences: exact tool/rule, what failed, and cost incurred (max 700 chars)>\",\"proposed_fix\":\"<optional 1-2 concise sentences: concrete change to tool/rule/harness (max 450 chars)>\"}]}</llm_feedback>\n\nIf you hit no genuine harness problems, output exactly:\n<llm_feedback>{\"items\":[]}</llm_feedback>";

/// Item cap of one block, of one item's problem text and of its proposed fix.
pub const MAX_ITEMS: usize = 5;
pub const MAX_ITEM_CHARS: usize = 700;
pub const MAX_FIX_CHARS: usize = 450;
/// `!feedback list`'s rows.
pub const LAST_N: usize = 10;

/// The kinds the prompt names; anything else (incl. the old `suggestion`) is stored as `friction`.
const KINDS: [&str; 3] = ["tool", "rule", "friction"];

/// Any tag whose name holds `feedback`, open or close, any case: the documented spellings and
/// every name a model invents (`<llm_feedback_v2>`, `<my_feedback_notes>`); the follow-up chips'
/// rule through the shared [`tag_block::tag`].
static TAG: LazyLock<Regex> = LazyLock::new(|| tag_block::tag("feedback"));

/// One stored feedback line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub kind: String,
    /// The problem text.
    pub text: String,
    /// The proposed fix; `""` when the model gave none.
    pub fix: String,
}

/// One row as `!feedback list` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub ts: i64,
    pub role: String,
    pub kind: String,
    pub text: String,
    pub fix: String,
}

/// What a feedback turn records besides its items.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Meta {
    pub job: String,
    pub channel: u64,
    pub repo: String,
    pub backend: String,
    pub model: String,
    /// The agent id that answered (`orchestrator`, `coder`, `base3`, ..); `""` for a backend
    /// without one (Claude, agy).
    pub role: String,
}

/// The store key of a thread's bound folder: `memory_ui::project_of` (the git remote, so worktrees
/// of one repo share one list; the path key outside git), the key goals and
/// preferences use (ROADMAP §4). No repo bound = `""` (rows pooled under the empty key).
pub fn repo_key(repo_path: Option<&str>) -> String {
    // silent-ok: no repo bound is the empty key, not a failure
    crate::memory_ui::project_of(repo_path).unwrap_or_default()
}

/// Real work: the gate settled green, or the repo moved since the turn's baseline. A red or an
/// unverified turn alone is not work the owner would review.
pub fn qualifies(verified: Option<bool>, changed: bool) -> bool {
    verified == Some(true) || changed
}

/// What one feedback reply held (owner 2026-11-21: three outcomes, not just "items or nothing").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    /// 1..=8 usable items: store them, show [`confirmation`].
    Items(Vec<Item>),
    /// A well-formed block without items, or a reply that never made one (the model says there is
    /// nothing to report): store nothing, show [`empty_line`], no warning.
    Empty,
    /// A feedback tag is present but unreadable (bad JSON, the wrong shape, no usable text, all
    /// blank): store nothing, answer with [`malformed_note`] and WARN `feedback: malformed block`.
    Malformed(&'static str),
}

/// What one block body held.
enum Body {
    Items(Vec<Item>),
    Empty,
    Malformed(&'static str),
}

/// The turn's visible line: `Some` when this was a feedback turn (`Job::kind`, never the prompt
/// text: the composed prompt carries the memory suffix and injected blocks, job f2081df6) and
/// `reply` is its answer. The outcomes are [`Parsed`]'s three; an error turn keeps its error text
/// (`None`).
pub fn turn(
    cards: &Cards,
    meta: &Meta,
    kind: crate::dispatch::TurnKind,
    reply: &str,
    error: bool,
) -> Option<String> {
    turn_new(cards, meta, kind, reply, error).map(|(line, _)| line)
}

/// [`turn`] plus the number of rows the reply added.
pub fn turn_new(
    cards: &Cards,
    meta: &Meta,
    kind: crate::dispatch::TurnKind,
    reply: &str,
    error: bool,
) -> Option<(String, usize)> {
    if error || kind != crate::dispatch::TurnKind::FeedbackAsk {
        return None;
    }
    Some(record_new(cards, meta, reply))
}

/// The role an Anvil turn's rows carry: the agent id of its mode; `""` for a backend with no
/// agent id (Claude, agy).
pub fn role_of(backend: &str, mode: crate::orchestrator::Mode) -> String {
    if crate::harness::backend_profile(backend).is_some() {
        mode.agent().to_owned()
    } else {
        String::new()
    }
}

/// The reply's outcome, stored when it holds items, and the one line the thread shows: the
/// confirmation, [`empty_line`], or [`malformed_note`]. A store error is a WARN line, never a
/// panic (`0 ใหม่ · ทั้งหมด 0`).
pub fn record(cards: &Cards, meta: &Meta, reply: &str) -> String {
    record_new(cards, meta, reply).0
}

/// [`record`] plus how many rows the reply added (0 for a reply with no items): the child asks
/// sum these into one combined line ([`combined_confirmation`]).
pub fn record_new(cards: &Cards, meta: &Meta, reply: &str) -> (String, usize) {
    let (visible, parsed) = parts(reply);
    match parsed {
        Parsed::Items(items) => {
            let mut outcome = "stored";
            let (new, total) = cards.with_conn(|conn| match insert(conn, meta, &items) {
                Ok(new) => match count(conn, &meta.repo) {
                    Ok(total) => (new, total),
                    Err(error) => {
                        tracing::warn!(job = %meta.job, path = %meta.repo, %error, "llm-feedback: count failed");
                        outcome = "count failed";
                        (new, 0)
                    }
                },
                Err(error) => {
                    tracing::warn!(job = %meta.job, path = %meta.repo, %error, "llm-feedback: not stored");
                    outcome = "not stored";
                    (0, 0)
                }
            });
            tracing::info!(
                job = %meta.job,
                channel = meta.channel,
                backend = %meta.backend,
                items = items.len(),
                new,
                total,
                len = visible.len(),
                outcome,
                "llm-feedback: turn"
            );
            (confirmation(new, total), new)
        }
        Parsed::Empty => {
            tracing::info!(
                job = %meta.job,
                channel = meta.channel,
                backend = %meta.backend,
                len = visible.len(),
                outcome = "empty",
                "llm-feedback: turn"
            );
            (empty_line(), 0)
        }
        Parsed::Malformed(reason) => {
            tracing::warn!(
                job = %meta.job,
                channel = meta.channel,
                backend = %meta.backend,
                reason,
                len = visible.len(),
                "feedback: malformed block"
            );
            (malformed_note(reason), 0)
        }
    }
}

/// The card the post-turn check posts: one line and one button.
pub fn card() -> Message {
    Message {
        content: t!(
            th: "📝 **รีวิวงานรอบนี้ไหม?** กดปุ่มเพื่อให้โมเดลบอกปัญหาที่เจอและข้อเสนอที่ทำให้เร็วขึ้น (ไม่กด = ไม่มีอะไรเกิดขึ้น)",
            en: "📝 **Review this turn?** Press the button and the model names the problems it hit and what would make it faster (nothing happens unless you press it)"
        )
        .to_owned(),
        components: vec![Component::ActionRow(ActionRow {
            id: None,
            components: vec![Component::Button(Button {
                id: None,
                custom_id: Some(CUSTOM_ID.to_owned()),
                disabled: false,
                emoji: None,
                label: Some(
                    t!(th: "📝 ขอ feedback", en: "📝 Get feedback").to_owned(),
                ),
                style: ButtonStyle::Secondary,
                url: None,
                sku_id: None,
            })],
        })],
        delete_button: DeleteButton::Reply,
        ..Message::default()
    }
}

/// The post-turn card's sync-docs button (owner 2026-12-07, docs/sync-docs.md); the router runs
/// the `!sync-docs` flow for it.
pub const SYNC_DOCS_CUSTOM_ID: &str = "saengharness:syncdocs:run";
/// The sync-docs button's kind: the segment after `saengharness:`.
pub const SYNC_DOCS_KIND: &str = "syncdocs";

/// [`card`] with the sync-docs button added to its row (the turn changed the repo).
pub fn card_with_sync_docs() -> Message {
    let mut card = card();
    if let Some(Component::ActionRow(row)) = card.components.first_mut() {
        row.components.push(Component::Button(Button {
            id: None,
            custom_id: Some(SYNC_DOCS_CUSTOM_ID.to_owned()),
            disabled: false,
            emoji: None,
            label: Some(t!(th: "📚 sync docs", en: "📚 Sync docs").to_owned()),
            style: ButtonStyle::Secondary,
            url: None,
            sku_id: None,
        }));
    }
    card
}

/// The one visible line of a feedback turn.
pub fn confirmation(new: usize, total: i64) -> String {
    t!(
        th: format!("📝 feedback: {new} ใหม่ · ทั้งหมด {total}"),
        en: format!("📝 feedback: {new} new · {total} total")
    )
}

/// The one line of an orchestrator ask that also asked its sub-agents: `new` rows over all agents,
/// the repo's `total`, and the per-role counts (`orchestrator 2, coder 2`; zero counts omitted).
pub fn combined_confirmation(per_role: &[(String, usize)], total: i64) -> String {
    let new: usize = per_role.iter().map(|(_, n)| n).sum();
    let roles: Vec<String> = per_role
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(role, n)| format!("{role} {n}"))
        .collect();
    let roles = if roles.is_empty() {
        String::new()
    } else {
        format!(" ({})", roles.join(", "))
    };
    t!(
        th: format!("📝 feedback: {new} ใหม่ · ทั้งหมด {total}{roles}"),
        en: format!("📝 feedback: {new} new · {total} total{roles}")
    )
}

/// The visible line when there was nothing to report: feedback is never mandatory.
pub fn empty_line() -> String {
    t!(th: "📝 feedback: ไม่มี feedback", en: "📝 feedback: none").to_owned()
}

/// The block the prompt asks for, verbatim: the malformed note quotes it so the model's next turn
/// can copy it.
pub const SHAPE: &str =
    r#"{"items":[{"kind":"tool|rule|friction","problem":"...","proposed_fix":"..."}]}"#;

/// Why [`Parsed::Malformed`]: model-facing (the note prints it) and short.
const NOT_JSON: &str = "the block is not JSON";
const NO_TEXT: &str = "no item carries a usable text";
const WRONG_SHAPE: &str = "the block is not an items array";

/// The note the thread gets when the model's block did not read: its next turn sees what was
/// wrong and the exact expected shape.
pub fn malformed_note(reason: &str) -> String {
    t!(
        th: format!("⚠️ feedback block ใช้ไม่ได้ ({reason}) — ตอบใหม่ด้วยบล็อกเดียว: `<llm_feedback>{SHAPE}</llm_feedback>` (1..=5 ข้อ)"),
        en: format!("⚠️ The feedback block did not read ({reason}) — answer with one block: `<llm_feedback>{SHAPE}</llm_feedback>` (1..=5 items)")
    )
}

/// The one repair turn after a block that did not read (owner 2026-11-22: one only, never a loop):
/// the same ask, the reason, and the exact shape. No stored row is quoted (owner 2026-11-27).
/// A second failure posts [`malformed_note`], so `turn` never sees this prompt.
pub fn repair_prompt(reason: &str) -> String {
    format!(
        "{ASK_PROMPT}\n\nYour previous answer's feedback block did not read ({reason}). Answer again with one block and nothing else: <llm_feedback>{SHAPE}</llm_feedback>"
    )
}

/// `!feedback list`'s text: the repo's newest [`LAST_N`] rows and its total.
pub fn list_text(cards: &Cards, repo: &str) -> String {
    let read = cards.with_conn(|conn| {
        let total = count(conn, repo)?;
        let rows = last(conn, repo, LAST_N)?;
        Ok::<_, rusqlite::Error>((rows, total))
    });
    match read {
        Ok((rows, total)) => render_list(repo, &rows, total),
        Err(error) => {
            tracing::warn!(path = repo, %error, "llm-feedback: list failed");
            unreadable_list()
        }
    }
}

/// The list text; pure.
pub fn render_list(repo: &str, rows: &[Entry], total: i64) -> String {
    // ROADMAP §4 P3: the pooled no-repo key has a name, never empty backticks.
    let repo = if repo.is_empty() {
        t!(th: "ไม่ผูก repo", en: "no repo")
    } else {
        repo
    };
    if rows.is_empty() {
        return t!(
            th: format!("📝 ยังไม่มี feedback ของ `{repo}`"),
            en: format!("📝 No feedback stored for `{repo}` yet")
        );
    }
    let mut lines = vec![t!(th: "### 📝 LLM feedback", en: "### 📝 LLM feedback").to_owned()];
    lines.push(format!("`{repo}`"));
    lines.extend(rows.iter().map(|row| {
        let head = if row.role.is_empty() {
            format!("• `{}` {}", row.kind, row.text)
        } else {
            format!("• `{}` `{}` {}", row.kind, row.role, row.text)
        };
        if row.fix.is_empty() {
            head
        } else {
            format!("{head}\n  Fix: {}", row.fix)
        }
    }));
    lines.push(t!(
        th: format!("-# รวมทั้งหมด {total} รายการ"),
        en: format!("-# {total} in total")
    ));
    lines.join("\n")
}

/// Every `!feedback` subcommand. The one source of bare `!feedback`'s list and of the usage line an
/// unknown argument gets (owner 2026-11-27); [`describe`] gives each its one line.
pub const COMMANDS: [&str; 6] = [
    "!feedback",
    "!feedback list",
    "!feedback export",
    "!feedback export all",
    "!feedback clear",
    "!feedback req|request|ask",
];

/// The one-line description of an entry of [`COMMANDS`], `t!` th/en.
fn describe(command: &str) -> &'static str {
    match command {
        "!feedback" => t!(th: "แสดงรายการคำสั่งนี้", en: "show this command list"),
        "!feedback req|request|ask" => t!(
            th: "ถามโมเดลขอ feedback ของงานนี้ตอนนี้",
            en: "ask the model for feedback on this task now"
        ),
        "!feedback list" => t!(
            th: "แสดง feedback ล่าสุดของ repo นี้และยอดรวม",
            en: "show this repo's newest feedback and its total"
        ),
        "!feedback export" => t!(
            th: "ส่ง feedback ของ repo นี้เป็นไฟล์ Markdown",
            en: "post this repo's feedback as a Markdown file"
        ),
        "!feedback export all" => t!(
            th: "ส่ง feedback ทุก repo ของเครื่องนี้เป็นไฟล์ Markdown",
            en: "post every repo's feedback on this machine as a Markdown file"
        ),
        "!feedback clear" => t!(
            th: "ล้าง feedback ทั้งเครื่อง (ทุก repo)",
            en: "wipe this machine's feedback, every repo"
        ),
        _ => "",
    }
}

/// Bare `!feedback`'s text: every subcommand with one line.
pub fn help_text() -> String {
    let lines = COMMANDS
        .iter()
        .map(|command| format!("• `{command}` — {}", describe(command)));
    let head = t!(th: "### 📝 คำสั่ง `!feedback`", en: "### 📝 `!feedback` commands");
    std::iter::once(head.to_owned())
        .chain(lines)
        .collect::<Vec<_>>()
        .join(
            "
",
        )
}

/// The line an unknown `!feedback` argument gets: every command word, then the help pointer.
pub fn usage_line() -> String {
    let words = COMMANDS
        .iter()
        .map(|command| format!("`{command}`"))
        .collect::<Vec<_>>()
        .join(", ");
    t!(
        th: format!("ใช้: {words} — รายละเอียดพิมพ์ `!feedback` เฉย ๆ"),
        en: format!("Usage: {words} — details: type bare `!feedback`")
    )
}

/// Largest Markdown part one export file carries; more rows go to the next numbered part
/// (below Discord's default 10 MB upload cap).
pub const EXPORT_PART_MAX: usize = 8_000_000;

/// One stored row as the export file shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRow {
    pub id: i64,
    pub ts: i64,
    pub repo: String,
    pub backend: String,
    pub model: String,
    pub kind: String,
    pub text: String,
    pub version: String,
    pub role: String,
    pub fix: String,
}

/// One file of an export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportFile {
    pub name: String,
    pub content: String,
}

/// The rows of `repo` (`None` = every repo), oldest first.
pub fn export_rows(conn: &Connection, repo: Option<&str>) -> rusqlite::Result<Vec<ExportRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, ts, repo, backend, model, kind, text, version, role, fix FROM llm_feedback \
         WHERE (?1 IS NULL OR repo = ?1) ORDER BY id ASC",
    )?;
    let rows = stmt.query_map(params![repo], |row| {
        Ok(ExportRow {
            id: row.get(0)?,
            ts: row.get(1)?,
            repo: row.get(2)?,
            backend: row.get(3)?,
            model: row.get(4)?,
            kind: row.get(5)?,
            text: row.get(6)?,
            version: row.get(7)?,
            role: row.get(8)?,
            fix: row.get(9)?,
        })
    })?;
    rows.collect()
}

/// `git:github.com/x/cpp` -> `cpp`; `C:\Foo Bar` -> `Foo Bar`; `` -> `no repo`
pub fn short_repo(repo: &str) -> String {
    if repo.is_empty() {
        return "no repo".to_owned();
    }
    let norm = repo.replace('\\', "/");
    norm.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_owned()
}

/// One row's Markdown section ; pure.
fn export_section(row: &ExportRow) -> String {
    let when = chrono::DateTime::from_timestamp(row.ts, 0)
        .map(|utc| {
            utc.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "?".to_owned()); // silent-ok: an out-of-range ts prints "?" in the header
    let role = if row.role.is_empty() {
        String::new()
    } else {
        format!(" {}", row.role)
    };
    let version = if row.version.is_empty() {
        String::new()
    } else {
        format!(" {}", row.version)
    };
    let fix = match row.fix.trim() {
        "" => String::new(),
        fix => format!("\nFix: {fix}"),
    };
    format!(
        "## #{} {when} [{}] {} · {}/{}{role}{version}\n{}{fix}\n\n",
        row.id,
        row.kind,
        short_repo(&row.repo),
        row.backend,
        row.model,
        row.text.trim()
    )
}

/// The export files for `rows` (oldest first): one Markdown file, or numbered parts of at most
/// `part_max` bytes (a section is never cut); each ends with a row-count footer. Pure; no rows =
/// no file. `label` is the file-name scope (`all` or the repo short name), `stamp` `YYYYMMDD-HHMM`.
pub fn render_export(
    rows: &[ExportRow],
    label: &str,
    stamp: &str,
    part_max: usize,
) -> Vec<ExportFile> {
    let mut parts: Vec<(String, usize)> = Vec::new();
    for row in rows {
        let section = export_section(row);
        match parts.last_mut() {
            Some((body, n)) if body.len() + section.len() <= part_max => {
                body.push_str(&section);
                *n += 1;
            }
            _ => parts.push((section, 1)),
        }
    }
    let total = parts.len();
    let label: String = label
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    parts
        .into_iter()
        .enumerate()
        .map(|(i, (body, n))| ExportFile {
            name: if total == 1 {
                format!("feedback-{label}-{stamp}.md")
            } else {
                format!("feedback-{label}-{stamp}-part{}of{total}.md", i + 1)
            },
            content: format!("{body}-- {n} row(s)\n"),
        })
        .collect()
}

/// What `!feedback export` posts when the scope holds no row.
pub fn export_empty(repo: Option<&str>) -> String {
    match repo {
        None => t!(
            th: "📝 ยังไม่มี feedback ในเครื่องนี้",
            en: "📝 No feedback stored on this machine yet"
        )
        .to_owned(),
        Some(repo) => render_list(repo, &[], 0),
    }
}

/// What `!feedback export` says when the table cannot be read.
pub fn export_failed() -> String {
    t!(
        th: "⚠️ อ่าน feedback จาก bot.db เพื่อ export ไม่ได้",
        en: "⚠️ Could not read the feedback table of bot.db to export it"
    )
    .to_owned()
}

/// `!feedback export` / `export all`: the files for `repo` (`None` = every repo); a failed read
/// is WARN + `None`.
pub fn export_files(cards: &Cards, repo: Option<&str>) -> Option<Vec<ExportFile>> {
    match cards.with_conn(|conn| export_rows(conn, repo)) {
        Ok(rows) => {
            let label = repo.map_or_else(|| "all".to_owned(), short_repo);
            let stamp = chrono::Local::now().format("%Y%m%d-%H%M").to_string();
            Some(render_export(&rows, &label, &stamp, EXPORT_PART_MAX))
        }
        Err(error) => {
            tracing::warn!(
                op = "export",
                scope = repo.unwrap_or("all"),
                %error,
                next = "nothing posted",
                "llm-feedback: export failed"
            );
            None
        }
    }
}

/// `!feedback clear`'s text (owner 2026-11-24): wipes this machine's whole `llm_feedback` table
/// (every repo, the no-repo pool too — a reset of the installed bot's feedback) and reports the
/// count; a failed delete is WARN + [`clear_failed`], never a panic.
pub fn clear_text(cards: &Cards) -> String {
    match cards.with_conn(clear) {
        Ok(gone) => {
            tracing::info!(gone, "llm-feedback: cleared");
            cleared(gone)
        }
        Err(error) => {
            tracing::warn!(%error, next = "the rows stay", "llm-feedback: clear failed");
            clear_failed()
        }
    }
}

/// Deletes every row of `llm_feedback`; returns how many went.
pub fn clear(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM llm_feedback", [])
}

/// What `!feedback clear` posts after the wipe.
pub fn cleared(gone: usize) -> String {
    t!(
        th: format!("🧹 `!feedback` — ล้าง feedback ของเครื่องนี้แล้ว {gone} รายการ (ทุก repo)"),
        en: format!("🧹 `!feedback` — cleared this machine's feedback: {gone} row(s), every repo")
    )
}

/// What `!feedback clear` says when the table could not be wiped (or there is no bot db).
pub fn clear_failed() -> String {
    t!(
        th: "⚠️ ล้าง feedback ใน bot.db ไม่ได้ — ข้อมูลยังอยู่ครบ",
        en: "⚠️ Could not clear the feedback table of bot.db — nothing was removed"
    )
    .to_owned()
}

/// What `!feedback list` says when the table cannot be read.
pub fn unreadable_list() -> String {
    t!(
        th: "⚠️ อ่าน feedback จาก bot.db ไม่ได้",
        en: "⚠️ Could not read the feedback table of bot.db"
    )
    .to_owned()
}

/// Inserts every item of `meta`'s repo once and returns how many rows were new. A text is a
/// repeat when its normal form (`preference::norm`: lower case, whitespace runs folded) matches a
/// stored row of the repo and role or an earlier item of this call (ROADMAP §4 P3; it was exact text).
pub fn insert(conn: &Connection, meta: &Meta, items: &[Item]) -> rusqlite::Result<usize> {
    let ts = now();
    // ponytail: reads every text of the repo per insert; fine at hundreds of rows, add a
    // `text_norm` column with an index when a repo's list grows past that.
    let mut seen: std::collections::HashSet<String> = conn
        .prepare("SELECT text FROM llm_feedback WHERE repo = ?1 AND role = ?2")?
        .query_map([&meta.repo, &meta.role], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .iter()
        .map(|text| crate::preference::norm(text))
        .collect();
    let mut new = 0;
    for item in items {
        let text = item.text.trim();
        if text.is_empty() || !seen.insert(crate::preference::norm(text)) {
            continue;
        }
        new += conn.execute(
            "INSERT INTO llm_feedback (ts, job_id, channel_id, repo, backend, model, kind, text, version, role, fix)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                ts,
                meta.job,
                meta.channel as i64,
                meta.repo,
                meta.backend,
                meta.model,
                item.kind,
                text,
                crate::VERSION,
                meta.role,
                item.fix.trim()
            ],
        )?;
    }
    Ok(new)
}

/// The file in a thread's session dir holding the unix second its last orchestrator feedback ask
/// finished asking children (owner 2026-11-27: the cut-off was the newest stored row, which an
/// ask whose answers stored nothing never moved, and asking a child bumps its session mtime, so
/// the same children were asked again and again).
pub const ASK_MARK_FILE: &str = "feedback_ask.ts";

/// The cut-off for [`children_to_ask`]: the mark in `session_dir`; 0 (= every child) when the
/// thread was never asked, and WARN + 0 when the mark is unreadable.
pub fn last_ask_mark(session_dir: &std::path::Path) -> i64 {
    let path = session_dir.join(ASK_MARK_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => text.trim().parse().unwrap_or_else(|error| {
            tracing::warn!(op = "last_ask_mark", path = %path.display(), %error, next = "ask every child", "llm-feedback: ask mark unreadable");
            0
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => {
            tracing::warn!(op = "last_ask_mark", path = %path.display(), %error, next = "ask every child", "llm-feedback: ask mark unreadable");
            0
        }
    }
}

/// Records "every child that ran before now was asked": call after the child asks finished, so a
/// child's own session write from its ask is not newer than the mark. A failed write is a WARN
/// (the next ask then re-asks those children).
pub fn write_ask_mark(session_dir: &std::path::Path) {
    let path = session_dir.join(ASK_MARK_FILE);
    if let Err(error) = std::fs::write(&path, now().to_string()) {
        tracing::warn!(op = "write_ask_mark", path = %path.display(), %error, next = "children asked again next time", "llm-feedback: ask mark not written");
    }
}

/// At most this many sub-agents are asked per feedback turn (newest first); the rest are logged.
pub const MAX_CHILD_ASKS: usize = 8;

/// One sub-agent folder `<session dir>/agents/<name>/` (`agent.json` of `crates/harness`
/// `tools/agents.rs`) whose session ran since the last ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Child {
    pub name: String,
    pub dir: std::path::PathBuf,
    /// `agent.json` `agent`: the role, stored as the rows' `role`.
    pub role: String,
    pub profile: String,
    /// `agent.json` `effort`: the level the child runs; `None` = its profile's own (older files).
    pub effort: Option<String>,
    pub model: String,
    pub cwd: Option<String>,
    pub parent_tree: Option<String>,
    /// Session file mtime, unix seconds.
    pub mtime: i64,
}

/// The sub-agents to ask: folders under `<session_dir>/agents` with a readable `agent.json` and a
/// session file (`main.json`) modified after `since` (0 = all), newest first, at most
/// [`MAX_CHILD_ASKS`]. A bad `agent.json` or a missing session is skipped with a WARN; pure apart
/// from the directory read.
pub fn children_to_ask(session_dir: &std::path::Path, since: i64) -> Vec<Child> {
    let root = session_dir.join("agents");
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) => {
            // A thread that spawned no sub-agent has no agents dir: not a failure.
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(op = "children_to_ask", path = %root.display(), %error, next = "no child asked", "llm-feedback: agents dir unreadable");
            }
            return Vec::new();
        }
    };
    let mut found: Vec<Child> = entries
        .filter_map(|entry| entry.ok()) // silent-ok: an unreadable entry is not a child
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| read_child(&entry.path()))
        .filter(|child| child.mtime > since)
        .collect();
    found.sort_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| a.name.cmp(&b.name)));
    if found.len() > MAX_CHILD_ASKS {
        let skipped: Vec<&str> = found[MAX_CHILD_ASKS..]
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        tracing::warn!(op = "children_to_ask", cap = MAX_CHILD_ASKS, skipped = %skipped.join(","), "llm-feedback: children over the cap skipped");
        found.truncate(MAX_CHILD_ASKS);
    }
    found
}

fn read_child(dir: &std::path::Path) -> Option<Child> {
    let name = dir.file_name()?.to_string_lossy().into_owned();
    let meta = std::fs::read_to_string(dir.join("agent.json"))
        .map_err(|e| e.to_string())
        .and_then(|text| serde_json::from_str::<Value>(&text).map_err(|e| e.to_string()));
    let meta = match meta {
        Ok(meta) => meta,
        Err(error) => {
            tracing::warn!(op = "children_to_ask", child = %name, %error, next = "skip", "llm-feedback: agent.json unreadable");
            return None;
        }
    };
    let text = |key: &str| meta[key].as_str().unwrap_or("").to_owned(); // silent-ok: an absent optional field is blank
    let role = text("agent");
    if role.is_empty() {
        tracing::warn!(op = "children_to_ask", child = %name, error = "agent.json has no agent", next = "skip", "llm-feedback: agent.json unreadable");
        return None;
    }
    let mtime = std::fs::metadata(dir.join(format!("{}.json", crate::harness::SESSION_ID)))
        .and_then(|m| m.modified())
        .ok() // silent-ok: no session file = the child never ran
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())?; // silent-ok: pre-1970 mtime = unusable
    Some(Child {
        name,
        dir: dir.to_path_buf(),
        role,
        profile: text("profile"),
        effort: meta["effort"].as_str().map(str::to_owned),
        model: text("model"),
        cwd: meta["cwd"].as_str().map(str::to_owned),
        parent_tree: meta["parent_tree"].as_str().map(str::to_owned),
        mtime: mtime.as_secs() as i64,
    })
}

/// How many rows `repo` holds.
pub fn count(conn: &Connection, repo: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM llm_feedback WHERE repo = ?1",
        [repo],
        |row| row.get(0),
    )
}

/// The newest `n` rows of `repo`, newest first.
pub fn last(conn: &Connection, repo: &str, n: usize) -> rusqlite::Result<Vec<Entry>> {
    let mut stmt = conn.prepare(
        "SELECT ts, role, kind, text, fix FROM llm_feedback WHERE repo = ?1 ORDER BY id DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![repo, n as i64], |row| {
        Ok(Entry {
            ts: row.get(0)?,
            role: row.get(1)?,
            kind: row.get(2)?,
            text: row.get(3)?,
            fix: row.get(4)?,
        })
    })?;
    rows.collect()
}

/// `_strip_and_extract_followups`'s shape for feedback: code spans are masked while parsing, so a
/// tag the reply only mentions is text, never a block. Returns the visible text and the outcome.
pub fn parts(text: &str) -> (String, Parsed) {
    // A fenced block that holds the marker is the bare form: parse it, do not mask it.
    let masked = tag_block::Masked::new(text, "\"items\"");
    if masked.spans.is_empty() {
        return strip_blocks(text);
    }
    let (stripped, parsed) = strip_blocks(&masked.text);
    let parsed = match parsed {
        Parsed::Items(items) => Parsed::Items(
            items
                .iter()
                .map(|item| Item {
                    kind: item.kind.clone(),
                    text: masked.unmask(&item.text),
                    fix: masked.unmask(&item.fix),
                })
                .collect(),
        ),
        other => other,
    };
    (masked.unmask(&stripped), parsed)
}

/// [`parts`]'s outcome alone: the three cases one feedback reply can be ([`Parsed`]).
pub fn parse_reply(text: &str) -> Parsed {
    parts(text).1
}

/// [`parts`] with the items only: the visible text and whatever read (empty for `Empty` and
/// `Malformed`). The smoke and the parser tests read this.
pub fn strip_and_extract(text: &str) -> (String, Vec<Item>) {
    let (visible, parsed) = parts(text);
    match parsed {
        Parsed::Items(items) => (visible, items),
        Parsed::Empty | Parsed::Malformed(_) => (visible, Vec::new()),
    }
}

/// A feedback-ask turn's streamed narration block (`STREAM_NARRATION`): the text it may post and,
/// when an open feedback tag outside code is not closed yet, the tail from that tag, held back
/// until the next flush brings its close tag (ROADMAP §4: the raw block streamed into the thread).
/// Complete blocks and the bare `{"items": …}` tail go the way [`parts`] strips them.
pub fn narration_split(text: &str) -> (String, Option<String>) {
    let visible = parts(text).0;
    let code: Vec<(usize, usize)> = CODE_SPAN
        .find_iter(&visible)
        .map(|m| (m.start(), m.end()))
        .collect();
    let open = TAG.captures_iter(&visible).find_map(|capture| {
        // A `captures_iter` match always fills group 0.
        let whole = capture.get(0).unwrap();
        let closing = capture.get(1).is_some_and(|g| g.as_str() == "/");
        let quoted = code
            .iter()
            .any(|(start, end)| *start <= whole.start() && whole.start() < *end);
        (!closing && !quoted).then_some(whole.start())
    });
    match open {
        Some(at) => (
            visible[..at].trim().to_owned(),
            Some(visible[at..].to_owned()),
        ),
        None => (visible, None),
    }
}

/// Every outermost feedback block ([`tag_block::extract`]): a mismatched pair
/// (`<llm_feedback_v2> … </llm_feedback>`) is one block. Unlike the chips, a stray close tag and an
/// unclosed open tag stay visible text (the narrator holds an open one, [`narration_split`]).
fn strip_blocks(text: &str) -> (String, Parsed) {
    let found = tag_block::extract(&TAG, text).blocks;
    let mut parsed = Parsed::Empty;
    let mut reason: Option<&'static str> = None;
    for block in &found {
        match body_items(&text[block.body.0..block.body.1]) {
            Body::Items(items) => {
                parsed = Parsed::Items(items);
                reason = None;
                break;
            }
            Body::Malformed(why) => reason = Some(why),
            Body::Empty => {}
        }
    }
    let mut spans: Vec<(usize, usize)> = found.iter().map(|b| (b.start, b.end)).collect();
    if reason.is_none()
        && matches!(parsed, Parsed::Empty)
        && let Some((start, bare)) = json_tail(text)
    {
        parsed = Parsed::Items(bare);
        spans.push((start, text.len()));
    }
    if let Some(why) = reason {
        parsed = Parsed::Malformed(why);
    }
    (tag_block::cut(text, spans).trim().to_string(), parsed)
}

/// The outcome of one block body: a `{"items": …}` object, a bare `[…]` array, or one object per
/// line (a nested tag is a line break). An empty or item-less body is `Empty`; a body that holds
/// a feedback shape and gives nothing readable is `Malformed` with the reason.
fn body_items(body: &str) -> Body {
    let body = TAG.replace_all(body, "\n");
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Body::Empty;
    }
    if let Some(value) = json_value(trimmed) {
        return match value_items(&value) {
            Ok(items) if items.is_empty() => Body::Empty,
            Ok(items) => Body::Items(items),
            Err(why) => Body::Malformed(why),
        };
    }
    let mut items = Vec::new();
    for line in crate::claude::stream::splitlines(&body) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(value) = json_value(line) else {
            return Body::Malformed(NOT_JSON);
        };
        match value_items(&value) {
            Ok(found) if found.is_empty() => return Body::Malformed(NO_TEXT),
            Ok(found) => items.extend(found),
            Err(why) => return Body::Malformed(why),
        }
    }
    items.truncate(MAX_ITEMS);
    if items.is_empty() {
        Body::Empty
    } else {
        Body::Items(items)
    }
}

/// `text` as one JSON value; a body that is not JSON is model prose, so the attempt is logged at
/// debug and `None` is the answer (the caller decides whether that is malformed or empty).
fn json_value(text: &str) -> Option<Value> {
    match serde_json::from_str::<Value>(text) {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::debug!(%error, len = text.len(), "llm-feedback: block is not JSON");
            None
        }
    }
}

/// A trailing bare block: the last `{…}` or `[…]` that runs to the end of the reply (a closing
/// fence may follow it).
fn json_tail(text: &str) -> Option<(usize, Vec<Item>)> {
    let starts: Vec<usize> = text
        .match_indices(&['{', '['][..])
        .map(|(at, _)| at)
        .collect();
    for &start in starts.iter().rev() {
        let Some(value) = tag_block::json_to_end(&text[start..]) else {
            continue;
        };
        let items = items_of(&value);
        if !items.is_empty() {
            return Some((start, items));
        }
    }
    None
}

/// Items of one JSON value in the shapes the prompt names, or the reason it is malformed: an
/// array of items, an object holding an `items` array, or one item object; capped at
/// [`MAX_ITEMS`].
fn value_items(value: &Value) -> Result<Vec<Item>, &'static str> {
    match value {
        Value::Array(list) => items_in(list),
        Value::Object(map) => match map.get("items") {
            Some(Value::Array(list)) => items_in(list),
            Some(_) => Err(WRONG_SHAPE),
            None => match item_of(value) {
                Some(item) => Ok(vec![item]),
                None => Err(NO_TEXT),
            },
        },
        _ => Err(WRONG_SHAPE),
    }
}

/// The items of one `items` array: empty = no items (fine), entries with no usable text = the
/// whole block is malformed.
fn items_in(list: &[Value]) -> Result<Vec<Item>, &'static str> {
    if list.is_empty() {
        return Ok(Vec::new());
    }
    let mut items: Vec<Item> = list.iter().filter_map(item_of).collect();
    if items.is_empty() {
        return Err(NO_TEXT);
    }
    items.truncate(MAX_ITEMS);
    Ok(items)
}

/// [`value_items`] as a plain list: a bare trailing block that reads as no items is prose.
fn items_of(value: &Value) -> Vec<Item> {
    // silent-ok: a bare block that cannot be read stays visible text, never a store
    value_items(value).unwrap_or_default()
}

/// One item object: the `problem` (old shape `text`) past [`MAX_ITEM_CHARS`] is cut, the optional
/// `proposed_fix` (old `fix`) past [`MAX_FIX_CHARS`] likewise, and the kind is one of [`KINDS`]
/// (lower case), else `friction`. No problem text = no item.
fn item_of(value: &Value) -> Option<Item> {
    let object = value.as_object()?;
    let cut = |keys: [&str; 2], max: usize| -> String {
        keys.iter()
            .find_map(|key| object.get(*key).and_then(Value::as_str))
            .map(|s| s.trim().chars().take(max).collect())
            .unwrap_or_default() // silent-ok: an absent or non-string key is "" (fix optional, problem checked below)
    };
    let text = cut(["problem", "text"], MAX_ITEM_CHARS);
    if text.is_empty() {
        return None;
    }
    Some(Item {
        kind: kind_of(object.get("kind")),
        text,
        fix: cut(["proposed_fix", "fix"], MAX_FIX_CHARS),
    })
}

fn kind_of(kind: Option<&Value>) -> String {
    let kind = match kind.and_then(Value::as_str) {
        Some(kind) => kind.trim().to_lowercase(),
        None => String::new(),
    };
    if KINDS.contains(&kind.as_str()) {
        kind
    } else {
        "friction".to_owned()
    }
}
