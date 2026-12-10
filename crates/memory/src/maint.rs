//! Memory DB maintenance (one pass per memory-feed tick): bounded FTS5 merge of every memory
//! FTS table and the `tool_uses` age delete. docs/memory-store.md#maintenance.

use common::config::{Settings, keys};
use rusqlite::{Connection, params};

/// Every FTS5 table of [`crate::store::SCHEMA`].
pub const FTS_TABLES: [&str; 6] = [
    "observations_fts",
    "observations_fts_tri",
    "observations_fts_word",
    "summaries_fts",
    "summaries_fts_tri",
    "summaries_fts_word",
];

/// Pages merged per table per pass (FTS5 `merge` command, bounded work).
const MERGE_PAGES: i64 = 200;

const DAY_MS: i64 = 86_400_000;

/// `[memory] tool_uses_keep_days`, clamped 0..=3650 (a negative value is 0 = keep all).
pub fn tool_uses_keep_days(settings: &Settings) -> i64 {
    settings.int(keys::MEMORY_TOOL_USES_KEEP_DAYS, 0, 3650)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MaintReport {
    pub fts_merged: usize,
    pub tool_uses_deleted: usize,
}

/// FTS merge on each table, then deletes `tool_uses` rows older than `keep_days` before
/// `now_ms` (`keep_days <= 0` keeps everything). Logs `op=memory.maint` once.
pub fn run_maintenance(
    conn: &Connection,
    now_ms: i64,
    keep_days: i64,
) -> rusqlite::Result<MaintReport> {
    let mut report = MaintReport::default();
    for table in FTS_TABLES {
        conn.execute(
            &format!("INSERT INTO {table}({table}, rank) VALUES('merge', ?1)"),
            params![MERGE_PAGES],
        )
        .inspect_err(|error| {
            tracing::error!(op = "memory.maint", table, %error, "memory-maint: fts merge failed");
        })?;
        report.fts_merged += 1;
    }
    if keep_days > 0 {
        let cutoff = now_ms.saturating_sub(keep_days.saturating_mul(DAY_MS));
        report.tool_uses_deleted = conn
            .execute(
                "DELETE FROM tool_uses WHERE created_at_epoch < ?1",
                params![cutoff],
            )
            .inspect_err(|error| {
                tracing::error!(op = "memory.maint", keep_days, cutoff, %error, "memory-maint: tool_uses delete failed");
            })?;
    }
    tracing::info!(
        op = "memory.maint",
        fts_merged = report.fts_merged,
        tool_uses_deleted = report.tool_uses_deleted,
        "memory-maint: done"
    );
    Ok(report)
}
