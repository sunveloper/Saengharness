//! Consolidation: decay, merge repeats, prune what faded.
//! Deterministic, no LLM. Archive first (`experience_archive`), and archive + rewrite share one
//! transaction: a failure rolls everything back and the store stays as it was. The 6 h loop
//! (`interval_s`) is the caller's.

use std::collections::HashMap;

use common::config::Settings;
use common::config::keys;
use rusqlite::{Connection, params};

use super::COLUMNS;

const DAY_S: f64 = 86_400.0;
const SIGNATURE_CHARS: usize = 200;
const DEFAULT_STEPS: &str = keys::SAENGHARNESS_CONSOLIDATE_STEPS.default;

/// Which steps run (`SAENGHARNESS_CONSOLIDATE_STEPS`, comma list).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Steps {
    pub merge: bool,
    pub prune: bool,
    pub strengthen: bool,
}

impl Steps {
    /// Comma list, trimmed, case-insensitive; unknown names ignored; empty = nothing runs.
    pub fn parse(raw: &str) -> Steps {
        let names: Vec<String> = raw.split(',').map(|s| s.trim().to_lowercase()).collect();
        let has = |n: &str| names.iter().any(|s| s == n);
        Steps {
            merge: has("merge"),
            prune: has("prune"),
            strengthen: has("strengthen"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConsolidateConfig {
    pub steps: Steps,
    /// Rows younger than this are never merged away or pruned.
    pub min_age_days: i64,
    pub halflife_days: i64,
    /// Rows older than `min_age_days` whose strength falls below this are pruned.
    pub prune_floor: f64,
    /// Loop period for the caller (wave 2).
    pub interval_s: u64,
}

impl Default for ConsolidateConfig {
    fn default() -> ConsolidateConfig {
        ConsolidateConfig {
            steps: Steps::parse(DEFAULT_STEPS),
            min_age_days: keys::SAENGHARNESS_CONSOLIDATE_MIN_AGE_DAYS.default,
            halflife_days: keys::SAENGHARNESS_DECAY_HALFLIFE_DAYS.default,
            prune_floor: keys::SAENGHARNESS_PRUNE_STRENGTH_FLOOR.default,
            interval_s: keys::SAENGHARNESS_CONSOLIDATE_INTERVAL_S.default as u64,
        }
    }
}

impl ConsolidateConfig {
    pub fn from_settings(settings: &Settings) -> ConsolidateConfig {
        let raw = settings.str(keys::SAENGHARNESS_CONSOLIDATE_STEPS);
        let raw = if raw.trim().is_empty() {
            DEFAULT_STEPS.to_owned()
        } else {
            raw
        };
        ConsolidateConfig {
            steps: Steps::parse(&raw),
            min_age_days: settings.int(keys::SAENGHARNESS_CONSOLIDATE_MIN_AGE_DAYS, 0, 3650),
            halflife_days: settings.int(keys::SAENGHARNESS_DECAY_HALFLIFE_DAYS, 1, 3650),
            prune_floor: settings
                .float(keys::SAENGHARNESS_PRUNE_STRENGTH_FLOOR, 0.0)
                .min(1.0),
            interval_s: settings.int(keys::SAENGHARNESS_CONSOLIDATE_INTERVAL_S, 60, 604_800) as u64,
        }
    }
}

/// `decay_strength`: confidence (default 0.3 error / 0.6 else) x `0.5^(age / halflife)`,
/// halflife floored at 0.5 day, negative age as 0, rounded to 6 places.
pub fn decay_strength(
    age_days: f64,
    status: &str,
    confidence: Option<f64>,
    halflife_days: f64,
) -> f64 {
    let base = confidence.unwrap_or(if status == "error" { 0.3 } else { 0.6 });
    let recency = 0.5_f64.powf(age_days.max(0.0) / halflife_days.max(0.5));
    (base * recency * 1e6).round() / 1e6
}

/// Merge key part: lowercase, whitespace collapsed, first 200 chars.
pub fn signature(prompt: &str) -> String {
    prompt
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
        .chars()
        .take(SIGNATURE_CHARS)
        .collect()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    pub scanned: usize,
    pub merged: usize,
    pub pruned: usize,
    pub strengthened: usize,
    /// The transaction failed and rolled back: nothing changed.
    pub aborted: bool,
}

struct Row {
    id: i64,
    ts: f64,
    status: String,
    confidence: f64,
    repo: String,
    prompt: String,
    repeat_count: i64,
}

/// One pass over the whole store at `now` (epoch s). Never errors: a failure is logged WARN and
/// returned as `aborted`.
pub fn consolidate(conn: &mut Connection, now: f64, cfg: &ConsolidateConfig) -> Report {
    match run(conn, now, cfg) {
        Ok(report) => {
            tracing::info!(
                count = report.scanned,
                merged = report.merged,
                pruned = report.pruned,
                strengthened = report.strengthened,
                "experience: consolidated"
            );
            report
        }
        Err((scanned, e)) => {
            tracing::warn!(count = scanned, error = %e, "experience: consolidation aborted");
            Report {
                scanned,
                aborted: true,
                ..Report::default()
            }
        }
    }
}

fn run(
    conn: &mut Connection,
    now: f64,
    cfg: &ConsolidateConfig,
) -> Result<Report, (usize, rusqlite::Error)> {
    let rows = load(conn).map_err(|e| (0, e))?;
    let scanned = rows.len();
    let min_age = cfg.min_age_days as f64;
    let halflife = cfg.halflife_days as f64;
    let age = |r: &Row| (now - r.ts) / DAY_S;

    // Merge: per (repo, signature) the newest row (ts, ties to the later id) survives; recent
    // losers stay. Winner's repeat_count absorbs the losers'.
    let mut merged: Vec<i64> = Vec::new();
    let mut bumps: HashMap<i64, i64> = HashMap::new();
    if cfg.steps.merge {
        let mut groups: HashMap<(String, String), Vec<usize>> = HashMap::new();
        for (i, r) in rows.iter().enumerate() {
            let sig = signature(&r.prompt);
            if !sig.is_empty() {
                groups.entry((r.repo.clone(), sig)).or_default().push(i);
            }
        }
        for members in groups.values().filter(|m| m.len() > 1) {
            let winner = *members
                .iter()
                .max_by(|&&a, &&b| rows[a].ts.total_cmp(&rows[b].ts).then(a.cmp(&b)))
                .expect("non-empty group");
            for &i in members {
                if i != winner && age(&rows[i]) >= min_age {
                    merged.push(rows[i].id);
                    *bumps.entry(rows[winner].id).or_default() += rows[i].repeat_count;
                }
            }
        }
        merged.sort_unstable();
    }

    // Prune: old and faded survivors.
    let survives = |r: &&Row| !merged.contains(&r.id);
    let strength = |r: &Row| decay_strength(age(r), &r.status, Some(r.confidence), halflife);
    let pruned: Vec<i64> = if cfg.steps.prune {
        rows.iter()
            .filter(survives)
            .filter(|r| age(r) >= min_age && strength(r) < cfg.prune_floor)
            .map(|r| r.id)
            .collect()
    } else {
        Vec::new()
    };
    let strengthen: Vec<(i64, f64)> = if cfg.steps.strengthen {
        rows.iter()
            .filter(survives)
            .filter(|r| !pruned.contains(&r.id))
            .map(|r| (r.id, strength(r)))
            .collect()
    } else {
        Vec::new()
    };

    common::store::write(conn, |tx| {
        let mut archive = tx.prepare(&format!(
            "INSERT INTO experience_archive (archived_at, reason, id, {COLUMNS}) \
             SELECT ?1, ?2, id, {COLUMNS} FROM experience WHERE id = ?3"
        ))?;
        for (reason, ids) in [("merge", &merged), ("prune", &pruned)] {
            for id in ids {
                archive.execute(params![now, reason, id])?;
            }
        }
        for (id, extra) in &bumps {
            tx.execute(
                "UPDATE experience SET repeat_count = repeat_count + ?1 WHERE id = ?2",
                params![extra, id],
            )?;
        }
        for id in merged.iter().chain(&pruned) {
            tx.execute("DELETE FROM experience WHERE id = ?1", [id])?;
        }
        for (id, s) in &strengthen {
            tx.execute(
                "UPDATE experience SET strength = ?1 WHERE id = ?2",
                params![s, id],
            )?;
        }
        Ok(())
    })
    .map_err(|e| (scanned, e))?;

    Ok(Report {
        scanned,
        merged: merged.len(),
        pruned: pruned.len(),
        strengthened: strengthen.len(),
        aborted: false,
    })
}

fn load(conn: &Connection) -> rusqlite::Result<Vec<Row>> {
    let mut stmt = conn.prepare(
        "SELECT id, ts, status, confidence, COALESCE(repo, ''), prompt, repeat_count \
         FROM experience ORDER BY id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Row {
            id: r.get(0)?,
            ts: r.get(1)?,
            status: r.get(2)?,
            confidence: r.get(3)?,
            repo: r.get(4)?,
            prompt: r.get(5)?,
            repeat_count: r.get(6)?,
        })
    })?;
    rows.collect()
}
