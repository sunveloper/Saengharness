//! Memory doctor (P13): one plain-data health report for `!memory doctor`, and the FTS repair
//! run at `Feed::open`. Doc: docs/memory-store.md#doctor-and-fts-repair.

use rusqlite::{Connection, OptionalExtension, params};

use crate::maint::FTS_TABLES;
use crate::search::ICU_SEGMENTER_VERSION;

/// `memory_meta` key of the last FTS repair: `<epoch seconds>|<table>|<reason>`.
pub const LAST_REPAIR_KEY: &str = "fts_last_repair";
/// `memory_meta` key of the segmenter stamp (see `search::ensure_segmenter_version`).
const SEGMENTER_KEY: &str = "icu_segmenter";
/// Outcome counters older than this many days are not shown.
const OUTCOME_DAYS: i64 = 30;
/// Fewer marker turns than this never warn on the outcome rate.
const OUTCOME_MIN_TURNS: i64 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Warn,
    Fail,
}

/// One named check; the name is a stable id, the bot renders the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: &'static str,
    pub status: Status,
}

/// Marker outcomes of one backend/model over the last 30 days.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutcomeRate {
    pub backend: String,
    pub model: String,
    pub valid: i64,
    pub invalid: i64,
    pub missing: i64,
    pub skipped: i64,
}

/// The last FTS repair recorded in `memory_meta`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastRepair {
    pub epoch_s: i64,
    pub table: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    pub observations: i64,
    pub summaries: i64,
    pub user_prompts: i64,
    pub tool_uses: i64,
    /// Oldest observation, epoch ms.
    pub first_row_epoch: Option<i64>,
    pub db_bytes: i64,
    /// Per FTS table: `None` = integrity-check passed, `Some(error)` = failed.
    pub fts: Vec<(&'static str, Option<String>)>,
    /// The stored segmenter stamp (`None` = never stamped).
    pub segmenter: Option<String>,
    pub orphan_obs_files: i64,
    pub orphan_tool_uses: i64,
    /// `sum(occurrence_count - 1)`: observations merged into an existing row (P8).
    pub merged_duplicates: i64,
    /// `tool_uses` per tool name, most used first, at most 10.
    pub tools: Vec<(String, i64)>,
    pub outcomes: Vec<OutcomeRate>,
    pub last_repair: Option<LastRepair>,
    pub checks: Vec<Check>,
}

fn one(conn: &Connection, sql: &str, p: Option<&str>) -> rusqlite::Result<i64> {
    conn.query_row(sql, [p], |r| r.get(0))
}

/// The report for `project` (`None` = every project): counts, tools and merged rows follow the
/// project; orphans, FTS, size and outcomes are database-wide.
pub fn report(conn: &Connection, project: Option<&str>) -> rusqlite::Result<DoctorReport> {
    let count = |table: &str| {
        one(
            conn,
            &format!(
                "SELECT COUNT(*) FROM {table} WHERE ?1 IS NULL OR project = ?1 COLLATE NOCASE"
            ),
            project,
        )
    };
    let observations = count("observations")?;
    let summaries = count("summaries")?;
    let user_prompts = count("user_prompts")?;
    let tool_uses = count("tool_uses")?;
    let first_row_epoch = conn.query_row(
        "SELECT MIN(created_at_epoch) FROM observations WHERE ?1 IS NULL OR project = ?1 COLLATE NOCASE",
        [project],
        |r| r.get(0),
    )?;
    let db_bytes = conn.query_row(
        "SELECT (SELECT page_count FROM pragma_page_count) * (SELECT page_size FROM pragma_page_size)",
        [],
        |r| r.get(0),
    )?;
    let mut fts = Vec::new();
    for table in FTS_TABLES {
        let res = conn.execute(
            &format!("INSERT INTO {table}({table}, rank) VALUES('integrity-check', 1)"),
            [],
        );
        fts.push((table, res.err().map(|e| e.to_string())));
    }
    let meta = |key: &str| -> rusqlite::Result<Option<String>> {
        conn.query_row("SELECT value FROM memory_meta WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .optional()
    };
    let segmenter = meta(SEGMENTER_KEY)?;
    let orphan_obs_files = conn.query_row(
        "SELECT COUNT(*) FROM obs_files WHERE observation_id NOT IN (SELECT id FROM observations)",
        [],
        |r| r.get(0),
    )?;
    let orphan_tool_uses = conn.query_row(
        "SELECT COUNT(*) FROM tool_uses WHERE observation_id IS NOT NULL
         AND observation_id NOT IN (SELECT id FROM observations)",
        [],
        |r| r.get(0),
    )?;
    let merged_duplicates = one(
        conn,
        "SELECT COALESCE(SUM(occurrence_count - 1), 0) FROM observations
         WHERE ?1 IS NULL OR project = ?1 COLLATE NOCASE",
        project,
    )?;
    let mut stmt = conn.prepare(
        "SELECT tool_name, COUNT(*) AS n FROM tool_uses WHERE ?1 IS NULL OR project = ?1 COLLATE NOCASE
         GROUP BY tool_name ORDER BY n DESC, tool_name LIMIT 10",
    )?;
    let tools = stmt
        .query_map([project], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(String, i64)>>>()?;
    let since = (chrono::Utc::now() - chrono::Duration::days(OUTCOME_DAYS))
        .format("%Y-%m-%d")
        .to_string();
    let mut stmt = conn.prepare(
        "SELECT backend, model, outcome, SUM(count) FROM obs_outcomes WHERE day >= ?1
         GROUP BY backend, model, outcome ORDER BY backend, model",
    )?;
    let mut outcomes: Vec<OutcomeRate> = Vec::new();
    for row in stmt.query_map([&since], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })? {
        let (backend, model, outcome, n) = row?;
        if outcomes
            .last()
            .is_none_or(|o| o.backend != backend || o.model != model)
        {
            outcomes.push(OutcomeRate {
                backend,
                model,
                ..Default::default()
            });
        }
        let last = outcomes.last_mut().expect("pushed above");
        match outcome.as_str() {
            "valid" => last.valid = n,
            "invalid" => last.invalid = n,
            "missing" => last.missing = n,
            _ => last.skipped = n,
        }
    }
    let last_repair = meta(LAST_REPAIR_KEY)?.and_then(|v| {
        let mut p = v.splitn(3, '|');
        Some(LastRepair {
            epoch_s: p.next()?.parse().unwrap_or_else(|error| {
                tracing::warn!(op = "memory.doctor", value = %v, %error, "memory-doctor: fts_last_repair stamp unparsable");
                0
            }),
            table: p.next()?.to_owned(),
            reason: p.next()?.to_owned(),
        })
    });
    let status = |bad: bool, level| if bad { level } else { Status::Ok };
    let poor_outcomes = outcomes.iter().any(|o| {
        let total = o.valid + o.invalid + o.missing;
        total >= OUTCOME_MIN_TURNS && o.valid * 2 < total
    });
    let checks = vec![
        Check {
            name: "fts_integrity",
            status: status(fts.iter().any(|(_, e)| e.is_some()), Status::Fail),
        },
        Check {
            name: "segmenter",
            status: status(
                segmenter.as_deref() != Some(ICU_SEGMENTER_VERSION),
                Status::Warn,
            ),
        },
        Check {
            name: "orphans",
            status: status(orphan_obs_files + orphan_tool_uses > 0, Status::Warn),
        },
        Check {
            name: "marker_outcomes",
            status: status(poor_outcomes, Status::Warn),
        },
    ];
    Ok(DoctorReport {
        observations,
        summaries,
        user_prompts,
        tool_uses,
        first_row_epoch,
        db_bytes,
        fts,
        segmenter,
        orphan_obs_files,
        orphan_tool_uses,
        merged_duplicates,
        tools,
        outcomes,
        last_repair,
        checks,
    })
}

/// One FTS table [`repair_fts`] rebuilt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repair {
    pub table: String,
    /// `missing_trigger` or `count_mismatch`.
    pub reason: &'static str,
}

/// The `CREATE TRIGGER <name>` statement as released in [`crate::store::SCHEMA`], sliced out of
/// it so the repair can never drift from the schema text.
pub fn trigger_sql(name: &str) -> Option<&'static str> {
    let schema = crate::store::SCHEMA;
    let start = schema.find(&format!("CREATE TRIGGER {name} "))?;
    let end = start + schema[start..].find("\nEND;")? + "\nEND;".len();
    Some(&schema[start..end])
}

/// Content table, its FTS tables (names derive from it) and the three sync triggers.
const GROUPS: [&str; 2] = ["observations", "summaries"];
const FTS_SUFFIXES: [&str; 3] = ["fts", "fts_tri", "fts_word"];
const TRIGGER_SUFFIXES: [&str; 3] = ["ai", "ad", "au"];

/// Checks the 3+3 FTS sync triggers and each FTS table's document count against its content
/// table; on a gap re-creates the missing triggers and runs FTS5 `rebuild`. Logs INFO
/// `op=memory.fts.repair table= reason=` per table and stamps [`LAST_REPAIR_KEY`].
pub fn repair_fts(conn: &mut Connection) -> rusqlite::Result<Vec<Repair>> {
    let mut plan: Vec<(String, &'static str, Vec<&'static str>)> = Vec::new();
    for content in GROUPS {
        let mut missing = Vec::new();
        for suffix in TRIGGER_SUFFIXES {
            let name = format!("{content}_{suffix}");
            let n: i64 = conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name = ?1",
                [&name],
                |r| r.get(0),
            )?;
            if n == 0 {
                missing.push(trigger_sql(&name).ok_or_else(|| {
                    rusqlite::Error::InvalidParameterName(format!("no schema trigger {name}"))
                })?);
            }
        }
        let rows: i64 =
            conn.query_row(&format!("SELECT COUNT(*) FROM {content}"), [], |r| r.get(0))?;
        for suffix in FTS_SUFFIXES {
            let table = format!("{content}_{suffix}");
            let docs: i64 =
                conn.query_row(&format!("SELECT COUNT(*) FROM {table}_docsize"), [], |r| {
                    r.get(0)
                })?;
            if !missing.is_empty() {
                plan.push((table, "missing_trigger", Vec::new()));
            } else if docs != rows {
                plan.push((table, "count_mismatch", Vec::new()));
            }
        }
        if let Some(first) = plan.iter_mut().find(|(t, _, _)| t.starts_with(content)) {
            first.2 = missing;
        }
    }
    if plan.is_empty() {
        return Ok(Vec::new());
    }
    let now_s = chrono::Utc::now().timestamp();
    common::store::write(conn, |tx| {
        for (table, reason, triggers) in &plan {
            for sql in triggers {
                tx.execute_batch(sql)?;
            }
            tx.execute(
                &format!("INSERT INTO {table}({table}) VALUES('rebuild')"),
                [],
            )?;
            tx.execute(
                "INSERT INTO memory_meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                params![LAST_REPAIR_KEY, format!("{now_s}|{table}|{reason}")],
            )?;
        }
        Ok(())
    })?;
    Ok(plan
        .into_iter()
        .map(|(table, reason, _)| {
            tracing::info!(op = "memory.fts.repair", table = %table, reason, "memory-doctor: fts table rebuilt");
            Repair { table, reason }
        })
        .collect())
}
