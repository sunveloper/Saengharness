// From claude-mem (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Read paths for the memory API: the SQLite [`Backend`] of mem-search, observations by file,
//! and worker-shaped JSON (snake_case) of stored rows.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params_from_iter, types::Value as Sql};
use serde_json::{Value, json};

use crate::mem_search::{Backend, Detail, IndexRow, Kind, project_memory_content, title_words};
use crate::search::{
    Filters, SearchOptions, search_observations, search_summaries, search_user_prompts,
};
use crate::store::{
    Observation, Order, Summary, UserPrompt, get_observations, get_summaries, normalize_path,
};

pub fn observation_json(o: &Observation) -> Value {
    json!({
        "id": o.id, "memory_session_id": o.memory_session_id, "project": o.project,
        "type": o.obs_type, "title": o.title, "subtitle": o.subtitle, "narrative": o.narrative,
        "facts": o.facts, "concepts": o.concepts, "files_read": o.files_read,
        "files_modified": o.files_modified, "prompt_number": o.prompt_number,
        "discovery_tokens": o.discovery_tokens, "content_hash": o.content_hash,
        "created_at": o.created_at, "created_at_epoch": o.created_at_epoch,
    })
}

pub fn summary_json(s: &Summary) -> Value {
    json!({
        "id": s.id, "memory_session_id": s.memory_session_id, "project": s.project,
        "request": s.request, "investigated": s.investigated, "learned": s.learned,
        "completed": s.completed, "next_steps": s.next_steps, "notes": s.notes,
        "files_read": s.files_read, "files_edited": s.files_edited,
        "prompt_number": s.prompt_number, "discovery_tokens": s.discovery_tokens,
        "created_at": s.created_at, "created_at_epoch": s.created_at_epoch,
    })
}

pub fn prompt_json(p: &UserPrompt) -> Value {
    json!({
        "id": p.id, "content_session_id": p.content_session_id,
        "memory_session_id": p.memory_session_id, "project": p.project,
        "prompt_number": p.prompt_number, "prompt_text": p.prompt_text,
        "created_at": p.created_at, "created_at_epoch": p.created_at_epoch,
    })
}

/// Newest matching rows fetched before ranking (at least `limit`).
const CANDIDATE_POOL: usize = 40;

/// Observations that read or modified any of `paths` (normalized): a path matches a stored file
/// exactly or, when it is a folder, a direct child of it (`dir/a.rs`, not `dir/sub/b.rs`), best first.
/// Candidates are the newest `max(40, limit)` matches; score = +2 when a queried path or a direct
/// child of one is in `files_modified`, +2 when the row touches <= 3 distinct files (else +1 when <= 8); one row per
/// `memory_session_id` (best score, tie newest); sorted by score desc, then newest first.
/// `projects` empty: every project; else any of them (case-insensitive).
pub fn observations_by_file(
    conn: &Connection,
    paths: &[String],
    projects: &[String],
    limit: usize,
) -> rusqlite::Result<Vec<Observation>> {
    let paths: Vec<String> = paths
        .iter()
        .map(|p| normalize_path(p))
        .filter(|p| !p.is_empty())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if paths.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let marks = |n: usize| vec!["?"; n].join(", ");
    let project_cond = if projects.is_empty() {
        String::new()
    } else {
        format!(
            "AND lower(o.project) IN ({})",
            vec!["lower(?)"; projects.len()].join(", ")
        )
    };
    // Direct-child LIKE patterns (`dir/%`); the Rust filter below drops grandchildren.
    let like = |p: &str| {
        let esc = p
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        format!("{esc}/%")
    };
    let sql = format!(
        "SELECT o.id, f.path FROM observations o JOIN obs_files f ON f.observation_id = o.id
         WHERE (f.path IN ({}) OR {}) {project_cond}
         ORDER BY o.created_at_epoch DESC, o.id DESC",
        marks(paths.len() * 2),
        vec!["f.path LIKE ? ESCAPE '\\'"; paths.len() * 2].join(" OR ")
    );
    let queried: HashSet<String> = paths.iter().cloned().collect();
    // `path` is `p` itself or a direct child `p/<name>` (no further `/`).
    let hits = |stored: &str| -> bool {
        let s = normalize_path(stored);
        queried.contains(&s)
            || queried.iter().any(|p| {
                s.strip_prefix(p.as_str())
                    .and_then(|r| r.strip_prefix('/'))
                    .is_some_and(|r| !r.is_empty() && !r.contains('/'))
            })
    };
    // Rows stored before `./` was stripped keep the `./` spelling (no row rewrite).
    let spelled: Vec<String> = paths
        .iter()
        .cloned()
        .chain(paths.iter().map(|p| format!("./{p}")))
        .collect();
    let mut args: Vec<Sql> = spelled.iter().cloned().map(Sql::Text).collect();
    args.extend(spelled.iter().map(|p| Sql::Text(like(p))));
    args.extend(projects.iter().cloned().map(Sql::Text));
    // ponytail: scans every row under the folder (grandchildren included), newest first, and stops
    // at the pool; a huge folder history is read in full before the filter, add SQL depth check then.
    let pool = limit.max(CANDIDATE_POOL);
    let mut ids: Vec<i64> = Vec::new();
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(args))?;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        if hits(&r.get::<_, String>(1)?) && !ids.contains(&id) {
            ids.push(id);
            if ids.len() >= pool {
                break;
            }
        }
    }
    drop(rows);
    drop(stmt);
    let candidates = get_observations(conn, &ids, Order::DateDesc)?;
    let score = |o: &Observation| -> u8 {
        let mut s = 0;
        if o.files_modified.iter().any(|f| hits(f)) {
            s += 2;
        }
        let distinct: HashSet<&String> = o.files_read.iter().chain(&o.files_modified).collect();
        match distinct.len() {
            0..=3 => s += 2,
            4..=8 => s += 1,
            _ => {}
        }
        s
    };
    let rank = |o: &Observation| (score(o), o.created_at_epoch, o.id);
    let mut best: HashMap<String, Observation> = HashMap::new();
    for o in candidates {
        match best.get(&o.memory_session_id) {
            Some(b) if rank(b) >= rank(&o) => {}
            _ => {
                best.insert(o.memory_session_id.clone(), o);
            }
        }
    }
    let mut out: Vec<Observation> = best.into_values().collect();
    out.sort_by_key(|o| std::cmp::Reverse(rank(o)));
    out.truncate(limit);
    Ok(out)
}

fn row_id(kind: Kind, id: i64) -> String {
    match kind {
        Kind::Observation => id.to_string(),
        Kind::Summary => format!("S{id}"),
        Kind::Prompt => format!("P{id}"),
    }
}

fn prompt_title(text: &str) -> String {
    common::text::clip_chars(text, 160).to_owned()
}

/// mem-search over the memory tables of one connection.
pub struct SqliteBackend<'a> {
    pub conn: &'a Connection,
}

impl Backend for SqliteBackend<'_> {
    fn search(
        &self,
        query: &str,
        project: Option<&str>,
        limit: usize,
    ) -> Result<Vec<IndexRow>, String> {
        let opts = SearchOptions {
            filters: Filters {
                project: project.map(str::to_string),
                ..Filters::default()
            },
            limit,
            ..SearchOptions::default()
        };
        let err = |e: rusqlite::Error| e.to_string();
        let mut rows: Vec<IndexRow> = Vec::new();
        let mut positions: Vec<usize> = Vec::new();
        for (pos, o) in search_observations(self.conn, query, &opts)
            .map_err(err)?
            .into_iter()
            .enumerate()
        {
            positions.push(pos);
            rows.push(IndexRow {
                id: row_id(Kind::Observation, o.id),
                kind: Kind::Observation,
                project: o.project,
                title: o.title,
                created_at: Some(o.created_at_epoch),
                obs_type: Some(o.obs_type),
            });
        }
        for (pos, s) in search_summaries(self.conn, query, &opts)
            .map_err(err)?
            .into_iter()
            .enumerate()
        {
            positions.push(pos);
            rows.push(IndexRow {
                id: row_id(Kind::Summary, s.id),
                kind: Kind::Summary,
                project: s.project,
                title: s.request.unwrap_or_else(|| "Untitled".into()),
                created_at: Some(s.created_at_epoch),
                obs_type: None,
            });
        }
        for (pos, p) in search_user_prompts(self.conn, query, &opts)
            .map_err(err)?
            .into_iter()
            .enumerate()
        {
            positions.push(pos);
            rows.push(IndexRow {
                id: row_id(Kind::Prompt, p.id),
                kind: Kind::Prompt,
                project: p.project,
                title: prompt_title(&p.prompt_text),
                created_at: Some(p.created_at_epoch),
                obs_type: None,
            });
        }
        // Each kind has its own budget: merge by title evidence, then per-kind rank, so a
        // full observation page never hides a stronger summary or prompt.
        let terms = title_words(query);
        let mut scored: Vec<(usize, usize, IndexRow)> = rows
            .into_iter()
            .zip(positions)
            .map(|(row, pos)| {
                let words: HashSet<String> = title_words(&row.title).into_iter().collect();
                (
                    terms.iter().filter(|t| words.contains(*t)).count(),
                    pos,
                    row,
                )
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        Ok(scored.into_iter().take(limit).map(|(.., r)| r).collect())
    }

    fn timeline(
        &self,
        anchor: &IndexRow,
        depth_before: usize,
        depth_after: usize,
    ) -> Result<Vec<IndexRow>, String> {
        let Some(epoch) = anchor.created_at else {
            return Ok(vec![anchor.clone()]);
        };
        let kind = match anchor.kind {
            Kind::Observation => "observation",
            Kind::Summary => "summary",
            Kind::Prompt => "prompt",
        };
        let numeric: i64 = anchor
            .id
            .trim_start_matches(['S', 'P'])
            .parse()
            .map_err(|_| format!("bad anchor id {}", anchor.id))?;
        let query = |cmp: &str, order: &str, limit: usize| -> rusqlite::Result<Vec<IndexRow>> {
            let sql = format!(
                "WITH memory_index AS (
                   SELECT id, project, title, type, created_at_epoch, 'observation' AS kind
                     FROM observations WHERE project = ?1 COLLATE NOCASE
                   UNION ALL
                   SELECT id, project, request AS title, NULL AS type, created_at_epoch, 'summary' AS kind
                     FROM summaries WHERE project = ?1 COLLATE NOCASE
                   UNION ALL
                   SELECT id, project, substr(prompt_text, 1, 160) AS title, NULL AS type, created_at_epoch, 'prompt' AS kind
                     FROM user_prompts WHERE project = ?1 COLLATE NOCASE
                 )
                 SELECT id, project, title, type, created_at_epoch, kind FROM memory_index
                 WHERE (created_at_epoch, kind, id) {cmp} (?2, ?3, ?4)
                 ORDER BY created_at_epoch {order}, kind {order}, id {order} LIMIT ?5"
            );
            self.conn
                .prepare(&sql)?
                .query_map(
                    rusqlite::params![anchor.project, epoch, kind, numeric, limit as i64],
                    |r| {
                        let kind = match r.get::<_, String>(5)?.as_str() {
                            "summary" => Kind::Summary,
                            "prompt" => Kind::Prompt,
                            _ => Kind::Observation,
                        };
                        Ok(IndexRow {
                            id: row_id(kind, r.get(0)?),
                            kind,
                            project: r.get(1)?,
                            title: r
                                .get::<_, Option<String>>(2)?
                                .unwrap_or_else(|| "Untitled".into()),
                            created_at: r.get(4)?,
                            obs_type: r.get(3)?,
                        })
                    },
                )?
                .collect()
        };
        let err = |e: rusqlite::Error| e.to_string();
        let mut rows = query("<", "DESC", depth_before).map_err(err)?;
        rows.reverse();
        rows.push(anchor.clone());
        rows.extend(query(">", "ASC", depth_after).map_err(err)?);
        Ok(rows)
    }

    fn fetch(&self, refs: &[IndexRow]) -> Result<Vec<Detail>, String> {
        let ids = |kind: Kind| -> Vec<i64> {
            refs.iter()
                .filter(|r| r.kind == kind)
                .filter_map(|r| {
                    r.id.trim_start_matches('S')
                        .parse()
                        .map_err(|e| tracing::warn!(id = %r.id, error = %e, "memory: index id not numeric"))
                        .ok()
                })
                .collect()
        };
        let err = |e: rusqlite::Error| e.to_string();
        let mut found: Vec<(String, String, Value)> = Vec::new();
        for o in
            get_observations(self.conn, &ids(Kind::Observation), Order::Relevance).map_err(err)?
        {
            found.push((o.id.to_string(), o.project.clone(), observation_json(&o)));
        }
        for s in get_summaries(self.conn, &ids(Kind::Summary), Order::DateDesc).map_err(err)? {
            found.push((format!("S{}", s.id), s.project.clone(), summary_json(&s)));
        }
        Ok(refs
            .iter()
            .filter_map(|r| {
                // The cursor authorizes a row, not a later row reusing its id elsewhere.
                let (_, _, json) = found
                    .iter()
                    .find(|(id, project, _)| *id == r.id && *project == r.project)?;
                let (content, truncated) = project_memory_content(json);
                Some(Detail {
                    row: r.clone(),
                    content,
                    truncated,
                })
            })
            .collect())
    }
}
