//! Shared helpers for the curated-memory tests: a temp DB with the curated schema and an
//! in-memory fake of the repo-memory rows (the observations table belongs to M4.2).

use std::cell::RefCell;
use std::collections::HashMap;

use memory::curated::{CuratedSettings, RepoMemoryRows, RepoRow, RowEdit, SCHEMA};
use rusqlite::Connection;

pub fn open_db() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = common::store::open(
        &dir.path().join("memory.db"),
        &[common::store::Migrations {
            crate_name: "curated_test",
            steps: &[SCHEMA],
        }],
    )
    .unwrap();
    (dir, conn)
}

/// Repo memory rows per project, in id order.
#[derive(Default)]
pub struct FakeRows {
    pub projects: RefCell<HashMap<String, Vec<RepoRow>>>,
    next: RefCell<i64>,
    pub applied: RefCell<Vec<(String, RowEdit)>>,
}

impl FakeRows {
    pub fn seed(&self, project: &str, texts: &[&str]) {
        let mut projects = self.projects.borrow_mut();
        let rows = projects.entry(project.to_string()).or_default();
        for text in texts {
            let id = self.bump();
            rows.push(RepoRow {
                id,
                text: (*text).to_string(),
            });
        }
    }

    #[allow(dead_code)] // used by tests/curated.rs only
    pub fn texts(&self, project: &str) -> Vec<String> {
        self.projects
            .borrow()
            .get(project)
            .map(|rows| rows.iter().map(|r| r.text.clone()).collect())
            .unwrap_or_default()
    }

    fn bump(&self) -> i64 {
        let mut next = self.next.borrow_mut();
        *next += 1;
        *next
    }
}

impl RepoMemoryRows for FakeRows {
    fn list(&self, _conn: &Connection, project: &str) -> rusqlite::Result<Vec<RepoRow>> {
        Ok(self
            .projects
            .borrow()
            .get(project)
            .cloned()
            .unwrap_or_default())
    }

    fn apply(&self, _conn: &Connection, project: &str, edits: &[RowEdit]) -> rusqlite::Result<()> {
        for edit in edits {
            self.applied
                .borrow_mut()
                .push((project.to_string(), edit.clone()));
            match edit {
                RowEdit::Insert(text) => {
                    let id = self.bump();
                    self.projects
                        .borrow_mut()
                        .entry(project.to_string())
                        .or_default()
                        .push(RepoRow {
                            id,
                            text: text.clone(),
                        });
                }
                RowEdit::Update { id, text } => {
                    let mut projects = self.projects.borrow_mut();
                    let row = projects
                        .get_mut(project)
                        .and_then(|rows| rows.iter_mut().find(|r| r.id == *id))
                        .expect("update of a missing row");
                    row.text = text.clone();
                }
                RowEdit::Delete(id) => {
                    let mut projects = self.projects.borrow_mut();
                    let rows = projects
                        .get_mut(project)
                        .expect("delete in a missing project");
                    let before = rows.len();
                    rows.retain(|r| r.id != *id);
                    assert_eq!(rows.len() + 1, before, "delete of a missing row");
                }
            }
        }
        Ok(())
    }
}

pub fn settings(memory_limit: usize, user_limit: usize) -> CuratedSettings {
    CuratedSettings {
        memory_limit,
        user_limit,
        ..CuratedSettings::default()
    }
}

pub const REPO: &str = "github.com/o/r";
