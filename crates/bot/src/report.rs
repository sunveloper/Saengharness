//! Daily progress report : docs/health-report.md.
//!
//! Deterministic: turns, goals, gates and failed health checks in the window go in,
//! one Discord message comes out, no model call. Fixed hierarchy: progress / risks & blockers /
//! next actions / evidence; when too long, evidence then next actions drop first, then the
//! per-repo progress cap shrinks. The dashboard button posts it once per day (reset 06:00 local).

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use crate::t;
use chrono::{Local, NaiveDateTime, TimeZone};
use rusqlite::{Connection, OptionalExtension};

/// Local hour the dashboard button re-enables.
pub const RESET_HOUR: u32 = 6;
/// Progress lines per repo before `… +N more`.
pub const PROGRESS_MAX: usize = 8;
pub const REPOS_MAX: usize = 5;
/// Discord's hard limit is 2,000.
pub const MESSAGE_MAX_CHARS: usize = 1_900;
const LINE_MAX: usize = 120;
const DAY: i64 = 86_400;

/// `report_state`: when the last report was posted (unix seconds).
pub const SCHEMA: &str = "CREATE TABLE report_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    last_report_at INTEGER NOT NULL
);";

/// One `registry_turns` row.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub job_id: String,
    pub repo_key: String,
    pub backend: Option<String>,
    /// `done` or `error`.
    pub status: String,
    pub ts: i64,
    pub prompt: String,
    /// The turn's token counters (`cache_read`, `cache_write`, `input`, ...).
    pub tokens: serde_json::Value,
}

/// One goal acceptance item.
#[derive(Debug, Clone, PartialEq)]
pub struct Acceptance {
    pub id: String,
    pub text: String,
    pub met: bool,
    pub met_at: Option<i64>,
}

/// An open gate question waiting for the owner.
#[derive(Debug, Clone, PartialEq)]
pub struct Gate {
    pub channel_id: u64,
    pub question: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Repo {
    pub label: String,
    pub acceptance: Vec<Acceptance>,
    pub turns: Vec<Turn>,
    pub gates: Vec<Gate>,
}

fn short(text: &str, limit: usize) -> String {
    common::text::clip_fit(
        &text.split_whitespace().collect::<Vec<_>>().join(" "),
        limit,
    )
}

fn met_in_window(repo: &Repo, since: i64, until: i64) -> Vec<&Acceptance> {
    repo.acceptance
        .iter()
        .filter(|a| a.met && (since..until).contains(&a.met_at.unwrap_or(0)))
        .collect()
}

/// `900` -> `900`, `4523` -> `4.5k`, `1_200_000` -> `1.2M`.
pub fn format_tokens(total: i64) -> String {
    if total < 1000 {
        total.to_string()
    } else if total < 1_000_000 {
        format!("{:.1}k", total as f64 / 1000.0)
    } else {
        format!("{:.1}M", total as f64 / 1_000_000.0)
    }
}

/// The Evidence cache line, or `None` when no turn carries `tokens.cache_read` (older turns and
/// backends without cache counters are skipped, not counted as 0% hit; total 0 is skipped too).
pub fn cache_line(turns: &[Turn]) -> Option<String> {
    let count = |tokens: &serde_json::Value, key: &str| tokens.get(key).and_then(|v| v.as_i64());
    let rows: Vec<(i64, i64, i64, i64)> = turns
        .iter()
        .filter_map(|t| {
            let read = count(&t.tokens, "cache_read")?;
            let written = count(&t.tokens, "cache_write").unwrap_or(0);
            let uncached = count(&t.tokens, "input").unwrap_or(0);
            let total = read + written + uncached;
            (total > 0).then_some((read, written, uncached, total))
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    let read: i64 = rows.iter().map(|r| r.0).sum();
    let written: i64 = rows.iter().map(|r| r.1).sum();
    let uncached: i64 = rows.iter().map(|r| r.2).sum();
    let grand = (read + written + uncached) as f64;
    let below = rows
        .iter()
        .filter(|r| (r.0 as f64 / r.3 as f64) < 0.5)
        .count();
    let hit = (100.0 * read as f64 / grand).round_ties_even();
    Some(format!(
        "  cache: hit {hit}% (read {} / written {} / uncached {}) over {} turns — {below} turns below 50%",
        format_tokens(read),
        format_tokens(written),
        format_tokens(uncached),
        rows.len(),
    ))
}

fn stamp(at: i64) -> String {
    Local
        .timestamp_opt(at, 0)
        .single()
        .map(|t| t.format("%d/%m %H:%M").to_string())
        .unwrap_or_else(|| at.to_string())
}

fn render(
    repos: &[&Repo],
    health: &[String],
    since: i64,
    until: i64,
    cap: usize,
    keep: usize,
) -> String {
    let mut lines = vec![t!(
        th: format!(
            "📊 **รายงานประจำวัน** ({} – {})",
            stamp(since),
            stamp(until)
        ),
        en: format!(
            "📊 **Daily report** ({} – {})",
            stamp(since),
            stamp(until)
        )
    )];

    lines.push("## Progress".to_owned());
    for repo in repos {
        let mut items: Vec<String> = met_in_window(repo, since, until)
            .iter()
            .map(|a| format!("• ✅ {}: {}", a.id, short(&a.text, LINE_MAX)))
            .collect();
        items.extend(repo.turns.iter().filter(|t| t.status == "done").map(|t| {
            format!(
                "• {} ({})",
                short(&t.prompt, LINE_MAX),
                t.backend.as_deref().unwrap_or("?")
            )
        }));
        lines.push(format!("**{}**", repo.label));
        if items.is_empty() {
            lines.push(t!(th: "(ไม่มีงานที่เสร็จ)", en: "(nothing finished)").to_owned());
        }
        lines.extend(items.iter().take(cap).cloned());
        if items.len() > cap {
            lines.push(format!("… +{} more", items.len() - cap));
        }
    }

    let mut risks = Vec::new();
    for repo in repos {
        let mut repo_risks: Vec<String> = repo
            .gates
            .iter()
            .map(|g| format!("⏸ <#{}> {}", g.channel_id, short(&g.question, LINE_MAX)))
            .collect();
        // Counter.most_common(3): by count, ties in first-seen order.
        let mut failed: Vec<(String, usize)> = Vec::new();
        for turn in repo.turns.iter().filter(|t| t.status == "error") {
            let prompt = short(&turn.prompt, 80);
            match failed.iter_mut().find(|(p, _)| *p == prompt) {
                Some((_, n)) => *n += 1,
                None => failed.push((prompt, 1)),
            }
        }
        failed.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        repo_risks.extend(failed.iter().take(3).map(|(p, n)| {
            if *n > 1 {
                format!("❌ {p} ×{n}")
            } else {
                format!("❌ {p}")
            }
        }));
        if !repo_risks.is_empty() {
            risks.push(format!("**{}**: {}", repo.label, repo_risks.join(" · ")));
        }
    }
    risks.extend(health.iter().map(|h| format!("🩺 {}", short(h, LINE_MAX))));
    lines.push("## Risks & blockers".to_owned());
    if risks.is_empty() {
        risks.push(t!(th: "(ไม่มี)", en: "(none)").to_owned());
    }
    lines.extend(risks);

    if keep >= 3 {
        let mut next = Vec::new();
        for repo in repos {
            let open: Vec<String> = repo
                .acceptance
                .iter()
                .filter(|a| !a.met)
                .take(5)
                .map(|a| format!("{}: {}", a.id, short(&a.text, 60)))
                .collect();
            if !open.is_empty() {
                next.push(format!("**{}**: {}", repo.label, open.join(" · ")));
            }
        }
        lines.push("## Next actions".to_owned());
        if next.is_empty() {
            next.push(t!(th: "(ไม่มี acceptance ค้าง)", en: "(no acceptance pending)").to_owned());
        }
        lines.extend(next);
    }

    if keep >= 4 {
        lines.push("## Evidence".to_owned());
        for repo in repos {
            let turns = &repo.turns;
            let done = turns.iter().filter(|t| t.status == "done").count();
            let jobs: Vec<&str> = turns.iter().take(6).map(|t| t.job_id.as_str()).collect();
            let backends: BTreeSet<&str> = turns
                .iter()
                .map(|t| t.backend.as_deref().unwrap_or("?"))
                .collect();
            lines.push(format!(
                "{}: {} turns ({done} done, {} failed) · jobs {} · {}",
                repo.label,
                turns.len(),
                turns.len() - done,
                jobs.join(", "),
                backends.into_iter().collect::<Vec<_>>().join(", ")
            ));
            if let Some(cache) = cache_line(turns) {
                lines.push(cache);
            }
        }
    }
    lines.join("\n")
}

/// The digest, or `None` when no repo did anything in `[since, until)`.
pub fn build_report(repos: &[Repo], health: &[String], since: i64, until: i64) -> Option<String> {
    let active: Vec<&Repo> = repos
        .iter()
        .filter(|r| !r.turns.is_empty() || !met_in_window(r, since, until).is_empty())
        .take(REPOS_MAX)
        .collect();
    if active.is_empty() {
        return None;
    }
    let mut text = String::new();
    for keep in [4, 3, 2] {
        for cap in (1..=PROGRESS_MAX).rev() {
            text = render(&active, health, since, until, cap, keep);
            if text.chars().count() <= MESSAGE_MAX_CHARS {
                return Some(text);
            }
        }
    }
    let mut cut: String = text.chars().take(MESSAGE_MAX_CHARS - 1).collect();
    cut.push('…');
    Some(cut)
}

// ── collecting the state ─────────────────────────────────────────────

/// A per-repo lookup by repo key.
pub type PerRepo<T> = Box<dyn Fn(&str) -> Vec<T> + Send + Sync>;

/// Per-repo sources the report joins with the turns (goal = M6.3, gates = M6.1).
pub struct Sources {
    pub goal: PerRepo<Acceptance>,
    pub gates: PerRepo<Gate>,
    /// Failed health checks as `"{id}: {detail}"`.
    pub health: Box<dyn Fn() -> Vec<String> + Send + Sync>,
}

/// Turns in `[since, until)` grouped by repo (busiest first, no-repo turns skipped), plus health.
pub fn collect(
    conn: &Connection,
    sources: &Sources,
    since: i64,
    until: i64,
) -> rusqlite::Result<(Vec<Repo>, Vec<String>)> {
    let mut stmt = conn.prepare(
        "SELECT job_id, repo_key, backend, status, ts, prompt, tokens FROM registry_turns
         WHERE ts >= ?1 AND ts < ?2 AND repo_key != '' ORDER BY ts",
    )?;
    let turns = stmt.query_map([since, until], |row| {
        let tokens: String = row.get(6)?;
        Ok(Turn {
            job_id: row.get(0)?,
            repo_key: row.get(1)?,
            backend: row.get(2)?,
            status: row.get(3)?,
            ts: row.get(4)?,
            prompt: row.get(5)?,
            tokens: serde_json::from_str(&tokens).unwrap_or_else(|_| serde_json::json!({})),
        })
    })?;
    let mut order: Vec<String> = Vec::new();
    let mut by_repo: HashMap<String, Vec<Turn>> = HashMap::new();
    for turn in turns {
        let turn = turn?;
        if !by_repo.contains_key(&turn.repo_key) {
            order.push(turn.repo_key.clone());
        }
        by_repo.entry(turn.repo_key.clone()).or_default().push(turn);
    }
    // Stable: equal counts keep first-seen order.
    order.sort_by_key(|key| std::cmp::Reverse(by_repo[key].len()));
    let repos = order
        .into_iter()
        .map(|key| {
            let turns = by_repo.remove(&key).unwrap_or_default(); // silent-ok: every key in `order` was inserted into by_repo above, Option never None
            Repo {
                label: key
                    .split_once(':')
                    .map_or(key.as_str(), |(_, rest)| rest)
                    .to_owned(),
                acceptance: (sources.goal)(&key),
                gates: (sources.gates)(&key),
                turns,
            }
        })
        .collect();
    Ok((repos, (sources.health)()))
}

// ── scheduling ───────────────────────────────────────────────────────

/// Unix seconds now.
pub fn now() -> i64 {
    Local::now().timestamp()
}

fn local_reset(now: i64, day_offset: i64) -> i64 {
    let date = Local
        .timestamp_opt(now, 0)
        .single()
        .map_or_else(|| chrono::Utc::now().date_naive(), |t| t.date_naive())
        + chrono::Duration::days(day_offset);
    let at: NaiveDateTime = date.and_hms_opt(RESET_HOUR, 0, 0).unwrap_or_default(); // silent-ok: RESET_HOUR is a valid constant hour, Option never None
    // ponytail: a DST gap at 06:00 moves the reset an hour later; no DST in the owner's zone.
    Local
        .from_local_datetime(&at)
        .earliest()
        .or_else(|| {
            Local
                .from_local_datetime(&(at + chrono::Duration::hours(1)))
                .earliest()
        })
        .map_or(now, |t| t.timestamp())
}

/// The most recent 06:00 at or before `now`.
pub fn last_reset_at(now: i64) -> i64 {
    let today = local_reset(now, 0);
    if today <= now {
        today
    } else {
        local_reset(now, -1)
    }
}

/// The first 06:00 strictly after `now`.
pub fn next_reset_at(now: i64) -> i64 {
    let today = local_reset(now, 0);
    if today > now {
        today
    } else {
        local_reset(now, 1)
    }
}

pub fn last_report_at(conn: &Connection) -> Option<i64> {
    conn.query_row(
        "SELECT last_report_at FROM report_state WHERE id = 1",
        [],
        |row| row.get(0),
    )
    .optional()
    .unwrap_or_else(|error| {
        tracing::warn!(%error, "report: state unreadable, treated as never posted");
        None
    })
}

pub fn remember_report(conn: &mut Connection, at: i64) -> rusqlite::Result<()> {
    common::store::write(conn, |tx| {
        tx.execute(
            "INSERT INTO report_state (id, last_report_at) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET last_report_at = excluded.last_report_at",
            [at],
        )
        .map(drop)
    })
}

/// True once a report was posted since the last 06:00.
pub fn used_today(conn: &Connection, now: i64) -> bool {
    last_report_at(conn).is_some_and(|last| last >= last_reset_at(now))
}

/// Builds the window's repos and failed health lines (production: [`collect`] on bot.db).
pub type Collect = Box<dyn Fn(i64, i64) -> Result<(Vec<Repo>, Vec<String>), String> + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Sent and remembered: the day's press is used.
    Posted,
    /// Nothing happened in the window; nothing sent, the press stays unused.
    Empty,
    /// Building or sending failed; the error was reported, the press stays unused.
    Failed,
    /// Already posted since 06:00, or another press is running.
    Used,
}

/// The dashboard's daily-report press: state, sources and a one-press-at-a-time lease.
pub struct Daily {
    conn: Mutex<Connection>,
    collect: Collect,
    busy: tokio::sync::Mutex<()>,
}

impl Daily {
    /// `conn` must carry [`SCHEMA`] (bot.db).
    pub fn new(conn: Connection, collect: Collect) -> Self {
        Self {
            conn: Mutex::new(conn),
            collect,
            busy: tokio::sync::Mutex::new(()),
        }
    }

    pub fn used_today(&self, now: i64) -> bool {
        self.conn
            .lock()
            .map(|conn| used_today(&conn, now))
            .unwrap_or(false)
    }

    /// One press: [`Outcome::Used`] while another runs or once posted today, else [`Self::run_once`].
    pub async fn press<F, Fut>(&self, now: i64, send: F) -> Outcome
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<(), String>>,
    {
        let Ok(_lease) = self.busy.try_lock() else {
            tracing::info!(reason = "press running", "report: press refused");
            return Outcome::Used;
        };
        if self.used_today(now) {
            tracing::info!(reason = "used today", "report: press refused");
            return Outcome::Used;
        }
        self.run_once(now, send).await
    }

    /// Builds the report since the last one (else the last 24 h) and sends it. Only
    /// [`Outcome::Posted`] is remembered.
    pub async fn run_once<F, Fut>(&self, now: i64, send: F) -> Outcome
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<(), String>>,
    {
        let last = self.conn.lock().ok().and_then(|conn| last_report_at(&conn));
        let since = last.unwrap_or(now - DAY);
        // ponytail: collect runs on the async thread (a few SQLite reads + the health probe);
        // move it to spawn_blocking if the window grows large.
        let text = match (self.collect)(since, now) {
            Ok((repos, health)) => build_report(&repos, &health, since, now),
            Err(error) => {
                tracing::error!(%error, "report: build failed");
                let notice = t!(
                    th: format!("⚠️ สร้าง report ประจำวันไม่สำเร็จ: {error}"),
                    en: format!("⚠️ Could not build the daily report: {error}")
                );
                if let Err(error) = send(notice).await {
                    tracing::error!(%error, "report: failure notice not sent");
                }
                return Outcome::Failed;
            }
        };
        let Some(text) = text else {
            tracing::info!(since, until = now, "report: empty window");
            return Outcome::Empty;
        };
        if let Err(error) = send(text).await {
            tracing::error!(%error, "report: send failed");
            return Outcome::Failed;
        }
        let remembered = match self.conn.lock() {
            Ok(mut conn) => remember_report(&mut conn, now).map_err(|e| e.to_string()),
            Err(_) => Err("state lock poisoned".to_owned()),
        };
        match remembered {
            Ok(()) => tracing::info!(since, until = now, "report: posted"),
            Err(error) => tracing::error!(%error, "report: posted but not remembered"),
        }
        Outcome::Posted
    }
}

/// Wakes at every 06:00 and runs `refresh` (the dashboard re-enables its button). Never returns.
pub async fn reset_loop<F, Fut>(refresh: F)
where
    F: Fn() -> Fut,
    Fut: Future<Output = ()>,
{
    loop {
        let wait = (next_reset_at(now()) - now()).max(1);
        tokio::time::sleep(Duration::from_secs(wait.unsigned_abs())).await;
        tracing::info!("report: reset, dashboard refresh");
        refresh().await;
    }
}
