//! The production repo store: each entry is one observation of the project's manual session
//! (`manual-content-<project>-saengharness`, the `/api/memory/save` layout), so
//! entries stay searchable and auto-captured observations never show up as entries.

use rusqlite::{Connection, params};

use super::{RepoMemoryRows, RepoRow, RowEdit};
use crate::{search, store};

/// Title chars kept from an entry's first line.
const TITLE_CHARS: usize = 80;
const KIND: &str = "discovery";
const SUBTITLE: &str = "Manual memory";

/// [`RepoMemoryRows`] over the `observations` table (`store::SCHEMA`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ObservationRows;

fn session(project: &str) -> String {
    format!("manual-content-{project}-saengharness")
}

/// `(title, content_hash, seg)` of one entry.
fn derived(session: &str, text: &str) -> (String, String, String) {
    let title: String = text
        .lines()
        .next()
        // silent-ok: Option, empty text has no first line
        .unwrap_or_default()
        .chars()
        .take(TITLE_CHARS)
        .collect();
    let hash = store::content_hash(session, &title, Some(text));
    let seg = search::observation_shadow(&title, Some(SUBTITLE), Some(text), &[], &[]);
    (title, hash, seg)
}

impl RepoMemoryRows for ObservationRows {
    fn list(&self, conn: &Connection, project: &str) -> rusqlite::Result<Vec<RepoRow>> {
        let mut stmt = conn.prepare(
            "SELECT id, narrative FROM observations WHERE memory_session_id = ?1 ORDER BY id",
        )?;
        stmt.query_map([session(project)], |r| {
            Ok(RepoRow {
                id: r.get(0)?,
                // silent-ok: NULL narrative is an empty text by design
                text: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            })
        })?
        .collect()
    }

    fn apply(&self, conn: &Connection, project: &str, edits: &[RowEdit]) -> rusqlite::Result<()> {
        let session = session(project);
        for edit in edits {
            match edit {
                RowEdit::Insert(text) => {
                    let (title, hash, seg) = derived(&session, text);
                    let epoch = store::now_ms();
                    conn.execute(
                        "INSERT INTO observations (memory_session_id, project, type, title, subtitle,
                            narrative, content_hash, seg, created_at, created_at_epoch)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                         ON CONFLICT (memory_session_id, content_hash) DO NOTHING",
                        params![
                            session,
                            project,
                            KIND,
                            title,
                            SUBTITLE,
                            text,
                            hash,
                            seg,
                            store::iso(epoch),
                            epoch
                        ],
                    )?;
                }
                RowEdit::Update { id, text } => {
                    let (title, hash, seg) = derived(&session, text);
                    conn.execute(
                        "UPDATE observations SET title = ?1, narrative = ?2, content_hash = ?3, seg = ?4
                         WHERE id = ?5 AND memory_session_id = ?6",
                        params![title, text, hash, seg, id, session],
                    )?;
                }
                RowEdit::Delete(id) => {
                    conn.execute(
                        "DELETE FROM observations WHERE id = ?1 AND memory_session_id = ?2",
                        params![id, session],
                    )?;
                }
            }
        }
        Ok(())
    }
}
