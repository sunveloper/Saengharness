// From claude-mem (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Cross-session tier-0 dedup by normalized title (P8) and reinforcement history (P9).
//! Doc: docs/memory-store.md, docs/memory-feed.md. The title key only finds a merge candidate;
//! [`exact_title_match`] (identifier tokens of the raw titles) decides.

use std::sync::LazyLock;

use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

/// Stamp in `memory_meta` key [`META_KEY`]; a normalizer change bumps it and re-keys every row.
pub const TITLE_KEY_VERSION: &str = "1";
pub const META_KEY: &str = "title_key_version";
/// Above this many rows to key, the backfill is skipped (WARN).
pub const BACKFILL_MAX_ROWS: usize = 50_000;
/// Reinforcement epochs kept per row (newest).
pub const MAX_REINFORCEMENT: usize = 10;
const DAY_S: i64 = 86_400;

static WORD_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{N}\p{M}]+").expect("static regex"));
static BOLD_WRAP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^__([\s\S]*\s[\s\S]*)__$").expect("static regex"));
static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!==?|[\p{L}\p{N}\p{M}._/\\:@#=<>+~-]+").expect("static regex"));
static DOTS_ONLY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\.+$").expect("static regex"));
static PATH_DOTS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[/\\]\.+$").expect("static regex"));
static SYMBOL_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[<>=]+|!==?)$").expect("static regex"));
static COLON_JOIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{N}\p{M}]:+[\p{L}\p{N}\p{M}]").expect("static regex"));
static DRIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z]:$").expect("static regex"));

/// NFKC, lowercase, runs of letters/digits/marks joined by one space. Thai vowel and tone signs
/// are marks and stay. `""` when no letter or digit is left.
pub fn normalize_title(title: &str) -> String {
    let folded: String = title.nfkc().collect::<String>().to_lowercase();
    let words: Vec<&str> = WORD_RUN.find_iter(&folded).map(|m| m.as_str()).collect();
    let out = words.join(" ");
    if out.chars().any(char::is_alphanumeric) {
        out
    } else {
        String::new()
    }
}

/// First 16 hex of `sha256(project \0 normalized title)`; `None` when the title normalizes to
/// nothing (such a row never merges).
pub fn title_key(project: &str, title: &str) -> Option<String> {
    let norm = normalize_title(title);
    if norm.is_empty() {
        return None;
    }
    let digest = Sha256::digest(format!("{project}\0{norm}"));
    Some(digest.iter().take(8).map(|b| format!("{b:02x}")).collect())
}

/// Identifier tokens of a raw title (paths, operators, `c++`, `a>0`, versions).
pub fn identifiers(title: &str) -> Vec<String> {
    let nfc: String = title.nfc().collect::<String>().to_lowercase();
    let trimmed = nfc.trim();
    let body = BOLD_WRAP
        .captures(trimmed)
        .and_then(|c| c.get(1))
        .map_or(trimmed, |m| m.as_str());
    TOKEN
        .find_iter(body)
        .map(|m| {
            let t = m.as_str();
            if DOTS_ONLY.is_match(t) || PATH_DOTS.is_match(t) {
                t.to_owned()
            } else {
                t.trim_end_matches('.').to_owned()
            }
        })
        .filter(|t| {
            DOTS_ONLY.is_match(t)
                || SYMBOL_TOKEN.is_match(t)
                || t.contains('/')
                || t.contains('\\')
                || (t.chars().any(char::is_alphanumeric)
                    && (t.contains(['.', '_', '@', '#', '=', '<', '>', '+', '~'])
                        || COLON_JOIN.is_match(t)
                        || DRIVE.is_match(t)))
        })
        .collect()
}

/// Same normalized key AND same identifier tokens: safe to merge.
pub fn exact_title_match(a: &str, b: &str) -> bool {
    let na = normalize_title(a);
    !na.is_empty() && na == normalize_title(b) && identifiers(a) == identifiers(b)
}

/// Merges `obs` into an existing row of the same project with the same title key that passes
/// [`exact_title_match`]: `occurrence_count + 1`, facts and file lists unioned (capped at
/// `max_facts` / `max_files`), `seg` refreshed, reinforcement appended. Returns the merged row id,
/// `None` when there is no candidate (the caller inserts a new row). Runs in the caller's
/// transaction.
pub fn merge_in(
    tx: &Connection,
    obs: &crate::store::NewObservation,
    now_s: i64,
    max_facts: usize,
    max_files: usize,
) -> rusqlite::Result<Option<i64>> {
    use crate::store::{FIELD_MAX_CHARS, clean, clean_list, json, list, paths};
    let title = clean(&obs.title, FIELD_MAX_CHARS);
    let Some(key) = title_key(&obs.project, &title) else {
        return Ok(None);
    };
    let candidates: Vec<(i64, String)> = tx
        .prepare(
            "SELECT id, title FROM observations WHERE project = ?1 AND title_key = ?2
             ORDER BY id DESC",
        )?
        .query_map(params![obs.project, key], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let Some((id, _)) = candidates
        .into_iter()
        .find(|(_, existing)| exact_title_match(existing, &title))
    else {
        return Ok(None);
    };
    type Stored = (
        Option<String>,
        Option<String>,
        String,
        String,
        String,
        String,
    );
    let (subtitle, narrative, facts, concepts, read, modified): Stored = tx.query_row(
        "SELECT subtitle, narrative, facts, concepts, files_read, files_modified
         FROM observations WHERE id = ?1",
        [id],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        },
    )?;
    let union = |old: Vec<String>, new: Vec<String>, max: usize| {
        let mut out = old;
        for item in new {
            if !out.contains(&item) {
                out.push(item);
            }
        }
        out.truncate(max);
        out
    };
    let facts = union(list(facts), clean_list(&obs.facts), max_facts);
    let read = union(list(read), paths(&obs.files_read), max_files);
    let modified = union(list(modified), paths(&obs.files_modified), max_files);
    let seg = crate::search::observation_shadow(
        &title,
        subtitle.as_deref(),
        narrative.as_deref(),
        &facts,
        &list(concepts),
    );
    tx.execute(
        "UPDATE observations SET occurrence_count = occurrence_count + 1, facts = ?1,
             files_read = ?2, files_modified = ?3, seg = ?4 WHERE id = ?5",
        params![json(&facts), json(&read), json(&modified), seg, id],
    )?;
    let mut file = tx.prepare(
        "INSERT OR IGNORE INTO obs_files (observation_id, kind, path) VALUES (?1, ?2, ?3)",
    )?;
    for (kind, items) in [("read", &read), ("modified", &modified)] {
        for path in items {
            file.execute(params![id, kind, path])?;
        }
    }
    reinforce_in(tx, id, now_s)?;
    Ok(Some(id))
}

/// Keys every row whose `title_key` is NULL (every row when the stored stamp is an older
/// version) in one transaction and stamps [`TITLE_KEY_VERSION`]. Returns rows keyed; 0 when the
/// stamp matches or the row cap skipped the pass. Call once on open.
pub fn backfill_title_keys(conn: &mut Connection) -> rusqlite::Result<usize> {
    backfill_with_cap(conn, BACKFILL_MAX_ROWS)
}

/// [`backfill_title_keys`] with an explicit row cap (tests).
pub fn backfill_with_cap(conn: &mut Connection, cap: usize) -> rusqlite::Result<usize> {
    let stamp: Option<String> = conn
        .query_row(
            "SELECT value FROM memory_meta WHERE key = ?1",
            [META_KEY],
            |r| r.get(0),
        )
        .optional()?;
    if stamp.as_deref() == Some(TITLE_KEY_VERSION) {
        return Ok(0);
    }
    let all = stamp.is_some();
    let rows: i64 = conn.query_row(
        "SELECT COUNT(*) FROM observations WHERE ?1 OR title_key IS NULL",
        [all],
        |r| r.get(0),
    )?;
    if rows as usize > cap {
        tracing::warn!(
            op = "memory.dedup.backfill",
            rows,
            cap,
            "memory-dedup: backfill skipped, op=memory.dedup.backfill skipped rows={rows}"
        );
        return Ok(0);
    }
    let keyed = common::store::write(conn, |tx| {
        let found: Vec<(i64, String, String)> = tx
            .prepare("SELECT id, project, title FROM observations WHERE ?1 OR title_key IS NULL")?
            .query_map([all], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut keyed = 0;
        for (id, project, title) in &found {
            let key = title_key(project, title);
            keyed += usize::from(key.is_some());
            tx.execute(
                "UPDATE observations SET title_key = ?1 WHERE id = ?2",
                params![key, id],
            )?;
        }
        tx.execute(
            "INSERT INTO memory_meta (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![META_KEY, TITLE_KEY_VERSION],
        )?;
        Ok(keyed)
    })?;
    tracing::info!(
        op = "memory.dedup.backfill",
        rows,
        keyed,
        "memory-dedup: title keys backfilled"
    );
    Ok(keyed)
}

/// Parses a `reinforced_at` column (JSON epoch seconds); a bad value reads as no history.
pub fn parse_reinforced(raw: &str) -> Vec<i64> {
    serde_json::from_str(raw)
        .map_err(|e| tracing::warn!(op = "memory.reinforce.parse", err = %e, "memory-dedup: reinforced_at unparsable, treated as empty"))
        .unwrap_or_default()
}

/// The history with `now_s` appended (newest [`MAX_REINFORCEMENT`] kept); `None` when the last
/// entry is on the same UTC day (one reinforcement per day).
pub fn appended(history: &[i64], now_s: i64) -> Option<Vec<i64>> {
    if history
        .last()
        .is_some_and(|last| last.div_euclid(DAY_S) == now_s.div_euclid(DAY_S))
    {
        return None;
    }
    let mut next = history.to_vec();
    next.push(now_s);
    let skip = next.len().saturating_sub(MAX_REINFORCEMENT);
    Some(next.split_off(skip))
}

/// Reinforces observation `id` at `now_s` (epoch seconds) inside the caller's transaction;
/// `true` when an entry was appended.
pub fn reinforce_in(tx: &Connection, id: i64, now_s: i64) -> rusqlite::Result<bool> {
    let raw: String = tx.query_row(
        "SELECT reinforced_at FROM observations WHERE id = ?1",
        [id],
        |r| r.get(0),
    )?;
    let Some(next) = appended(&parse_reinforced(&raw), now_s) else {
        return Ok(false);
    };
    tx.execute(
        "UPDATE observations SET reinforced_at = ?1 WHERE id = ?2",
        params![
            serde_json::to_string(&next).unwrap_or_else(|_| "[]".into()),
            id
        ],
    )?;
    Ok(true)
}

/// ACT-R strength: `ln(1 + age^-0.5 + sum(reinforce_age^-0.5))`, ages in days floored at 1 h.
pub fn act_r_score(epoch_ms: i64, reinforced_s: &[i64], now_ms: i64) -> f64 {
    let age = |ms: i64| ((now_ms - ms) as f64 / 86_400_000.0).max(1.0 / 24.0);
    let own = age(epoch_ms).powf(-0.5);
    let re: f64 = reinforced_s
        .iter()
        .map(|s| age(s.saturating_mul(1000)).powf(-0.5))
        .sum();
    (1.0 + own + re).ln()
}
