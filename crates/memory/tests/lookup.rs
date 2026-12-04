//! `memory::lookup`: worker-shaped JSON of stored rows and the SQLite mem-search backend
//! (search across kinds, timeline, fetch, query errors) on real temp-dir SQLite.

use common::store::open;
use memory::lookup::{
    SqliteBackend, observation_json, observations_by_file, prompt_json, summary_json,
};
use memory::mem_search::{Backend, IndexRow, Kind};
use memory::search::{SearchOptions, search_user_prompts};
use memory::store::{
    NewObservation, NewSummary, NewUserPrompt, Order, get_observations, get_summaries,
    insert_observation, insert_summary, insert_user_prompt,
};
use rusqlite::Connection;

const PROJECT: &str = "lookup-fixture";
const OTHER: &str = "lookup-other";
// 2026-10-08T12:00:00Z
const EPOCH: i64 = 1_791_460_800_000;

fn db() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&dir.path().join("memory.db"), &[memory::MIGRATIONS]).unwrap();
    (dir, conn)
}

fn obs(conn: &mut Connection, project: &str, title: &str, narrative: &str, epoch: i64) -> i64 {
    insert_observation(
        conn,
        &NewObservation {
            memory_session_id: format!("s-{project}"),
            project: project.into(),
            obs_type: "decision".into(),
            title: title.into(),
            narrative: Some(narrative.into()),
            prompt_number: 3,
            discovery_tokens: 42,
            created_at_epoch: Some(epoch),
            ..Default::default()
        },
    )
    .unwrap()
    .expect("stored")
}

fn summary(conn: &mut Connection, project: &str, request: Option<&str>, epoch: i64) -> i64 {
    insert_summary(
        conn,
        &NewSummary {
            memory_session_id: format!("s-{project}"),
            project: project.into(),
            request: request.map(Into::into),
            learned: Some("zephyr learned".into()),
            prompt_number: 2,
            created_at_epoch: Some(epoch),
            ..Default::default()
        },
    )
    .unwrap()
}

fn prompt(conn: &mut Connection, project: &str, text: &str, epoch: i64) -> i64 {
    insert_user_prompt(
        conn,
        &NewUserPrompt {
            content_session_id: "c-1".into(),
            memory_session_id: format!("s-{project}"),
            project: project.into(),
            prompt_number: 1,
            prompt_text: text.into(),
            created_at_epoch: Some(epoch),
        },
    )
    .unwrap()
}

fn row(id: &str, kind: Kind, project: &str, epoch: Option<i64>) -> IndexRow {
    IndexRow {
        id: id.into(),
        kind,
        project: project.into(),
        title: "t".into(),
        created_at: epoch,
        obs_type: None,
    }
}

fn ids(rows: &[IndexRow]) -> Vec<&str> {
    rows.iter().map(|r| r.id.as_str()).collect()
}

#[test]
fn json_shapes_are_snake_case_worker_records() {
    let (_dir, mut conn) = db();
    let o = obs(&mut conn, PROJECT, "Shape title", "Shape body", EPOCH);
    let s = summary(&mut conn, PROJECT, Some("Shape request"), EPOCH + 1);
    let p = prompt(&mut conn, PROJECT, "shape prompt", EPOCH + 2);

    let o = get_observations(&conn, &[o], Order::Relevance)
        .unwrap()
        .remove(0);
    let v = observation_json(&o);
    assert_eq!(v["id"], o.id);
    assert_eq!(v["memory_session_id"], format!("s-{PROJECT}"));
    assert_eq!(v["type"], "decision");
    assert_eq!(v["title"], "Shape title");
    assert_eq!(v["narrative"], "Shape body");
    assert_eq!(v["prompt_number"], 3);
    assert_eq!(v["discovery_tokens"], 42);
    assert_eq!(v["created_at_epoch"], EPOCH);
    assert_eq!(v["content_hash"], o.content_hash);
    assert!(v["subtitle"].is_null());
    assert_eq!(v["files_modified"], serde_json::json!([]));

    let s = get_summaries(&conn, &[s], Order::Relevance)
        .unwrap()
        .remove(0);
    let v = summary_json(&s);
    assert_eq!(v["request"], "Shape request");
    assert_eq!(v["learned"], "zephyr learned");
    assert!(v["next_steps"].is_null());
    assert_eq!(v["files_edited"], serde_json::json!([]));
    assert_eq!(v["prompt_number"], 2);
    assert_eq!(v["created_at_epoch"], EPOCH + 1);

    let p = search_user_prompts(&conn, "shape", &SearchOptions::default())
        .unwrap()
        .into_iter()
        .find(|row| row.id == p)
        .unwrap();
    let v = prompt_json(&p);
    assert_eq!(v["content_session_id"], "c-1");
    assert_eq!(v["prompt_text"], "shape prompt");
    assert_eq!(v["prompt_number"], 1);
    assert_eq!(v["created_at_epoch"], EPOCH + 2);
}

#[test]
fn observations_by_file_without_paths_or_limit_is_empty() {
    let (_dir, mut conn) = db();
    insert_observation(
        &mut conn,
        &NewObservation {
            memory_session_id: "s".into(),
            project: PROJECT.into(),
            obs_type: "change".into(),
            title: "touch".into(),
            files_read: vec!["src/a.rs".into()],
            created_at_epoch: Some(EPOCH),
            ..Default::default()
        },
    )
    .unwrap();
    // Only blank/slash-only spellings normalize to nothing.
    let blank = ["".to_string(), "///".to_string()];
    assert!(
        observations_by_file(&conn, &blank, &[], 5)
            .unwrap()
            .is_empty()
    );
    assert!(observations_by_file(&conn, &[], &[], 5).unwrap().is_empty());
    let a = ["src/a.rs".to_string()];
    assert!(observations_by_file(&conn, &a, &[], 0).unwrap().is_empty());
    // Read-only paths match too, and the project list filters.
    assert_eq!(observations_by_file(&conn, &a, &[], 5).unwrap().len(), 1);
    assert!(
        observations_by_file(&conn, &a, &[OTHER.to_string()], 5)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn search_merges_kinds_with_prefixed_ids_and_title_evidence_first() {
    let (_dir, mut conn) = db();
    let o = obs(
        &mut conn,
        PROJECT,
        "zephyr only",
        "zephyr quartz notes",
        EPOCH,
    );
    let s = summary(&mut conn, PROJECT, Some("zephyr quartz plan"), EPOCH + 1);
    let long = format!("zephyr quartz {}", "x".repeat(300));
    let p = prompt(&mut conn, PROJECT, &long, EPOCH + 2);
    obs(
        &mut conn,
        OTHER,
        "zephyr quartz elsewhere",
        "zephyr quartz",
        EPOCH,
    );

    let backend = SqliteBackend { conn: &conn };
    let rows = backend.search("zephyr quartz", Some(PROJECT), 10).unwrap();
    assert!(rows.iter().all(|r| r.project == PROJECT), "{rows:?}");
    // Prompt title is the first 160 chars; all three kinds are present with their prefixes.
    let by_id = |id: &str| {
        rows.iter()
            .find(|r| r.id == id)
            .unwrap_or_else(|| panic!("{id} in {rows:?}"))
    };
    let obs_row = by_id(&o.to_string());
    assert_eq!(obs_row.kind, Kind::Observation);
    assert_eq!(obs_row.obs_type.as_deref(), Some("decision"));
    assert_eq!(obs_row.created_at, Some(EPOCH));
    let sum_row = by_id(&format!("S{s}"));
    assert_eq!(sum_row.kind, Kind::Summary);
    assert_eq!(sum_row.title, "zephyr quartz plan");
    assert!(sum_row.obs_type.is_none());
    let prompt_row = by_id(&format!("P{p}"));
    assert_eq!(prompt_row.kind, Kind::Prompt);
    assert_eq!(prompt_row.title.chars().count(), 160);
    assert!(prompt_row.title.starts_with("zephyr quartz xxx"));
    // Both title words: summary and prompt outrank the observation that matches only one.
    let pos = |id: &str| rows.iter().position(|r| r.id == id).unwrap();
    assert!(pos(&format!("S{s}")) < pos(&o.to_string()), "{rows:?}");
    assert!(pos(&format!("P{p}")) < pos(&o.to_string()), "{rows:?}");
    // The limit applies after the merge; without a project filter other projects appear.
    assert_eq!(
        backend
            .search("zephyr quartz", Some(PROJECT), 2)
            .unwrap()
            .len(),
        2
    );
    let all = backend.search("zephyr quartz", None, 20).unwrap();
    assert!(all.iter().any(|r| r.project == OTHER));
}

#[test]
fn search_titles_a_summary_without_request_untitled() {
    let (_dir, mut conn) = db();
    let s = summary(&mut conn, PROJECT, None, EPOCH);
    let backend = SqliteBackend { conn: &conn };
    let rows = backend.search("zephyr", Some(PROJECT), 5).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, format!("S{s}"));
    assert_eq!(rows[0].title, "Untitled");
}

#[test]
fn timeline_lists_neighbours_of_every_kind_around_the_anchor() {
    let (_dir, mut conn) = db();
    let o1 = obs(&mut conn, PROJECT, "first step", "n1", EPOCH + 1);
    let s1 = summary(&mut conn, PROJECT, Some("second step"), EPOCH + 2);
    let anchor_id = obs(&mut conn, PROJECT, "anchor step", "n3", EPOCH + 3);
    let p1 = prompt(&mut conn, PROJECT, "fourth step", EPOCH + 4);
    let s2 = summary(&mut conn, PROJECT, None, EPOCH + 5);
    obs(&mut conn, PROJECT, "far future", "n6", EPOCH + 6);
    obs(&mut conn, OTHER, "other project", "n7", EPOCH + 3);

    let backend = SqliteBackend { conn: &conn };
    let anchor = row(
        &anchor_id.to_string(),
        Kind::Observation,
        PROJECT,
        Some(EPOCH + 3),
    );
    let rows = backend.timeline(&anchor, 2, 2).unwrap();
    assert_eq!(
        ids(&rows),
        [
            o1.to_string(),
            format!("S{s1}"),
            anchor_id.to_string(),
            format!("P{p1}"),
            format!("S{s2}"),
        ]
    );
    let kinds: Vec<Kind> = rows.iter().map(|r| r.kind).collect();
    assert_eq!(
        kinds,
        [
            Kind::Observation,
            Kind::Summary,
            Kind::Observation,
            Kind::Prompt,
            Kind::Summary
        ]
    );
    assert_eq!(rows[0].obs_type.as_deref(), Some("decision"));
    assert_eq!(rows[1].title, "second step");
    assert_eq!(rows[3].title, "fourth step");
    assert_eq!(rows[4].title, "Untitled");
    assert_eq!(rows[4].created_at, Some(EPOCH + 5));
    // The anchor row is the caller's, returned as given.
    assert_eq!(rows[2], anchor);
    // Depth bounds each side; zero depth leaves just the anchor.
    assert_eq!(backend.timeline(&anchor, 1, 0).unwrap().len(), 2);
    assert_eq!(
        ids(&backend.timeline(&anchor, 0, 0).unwrap()),
        [anchor_id.to_string()]
    );
}

#[test]
fn timeline_anchored_on_a_summary_or_prompt_parses_the_prefixed_id() {
    let (_dir, mut conn) = db();
    let o = obs(&mut conn, PROJECT, "before", "n", EPOCH);
    let s = summary(&mut conn, PROJECT, Some("mid"), EPOCH + 1);
    let p = prompt(&mut conn, PROJECT, "after", EPOCH + 2);
    let backend = SqliteBackend { conn: &conn };

    let sa = row(&format!("S{s}"), Kind::Summary, PROJECT, Some(EPOCH + 1));
    assert_eq!(
        ids(&backend.timeline(&sa, 1, 1).unwrap()),
        [o.to_string(), format!("S{s}"), format!("P{p}")]
    );
    let pa = row(&format!("P{p}"), Kind::Prompt, PROJECT, Some(EPOCH + 2));
    assert_eq!(
        ids(&backend.timeline(&pa, 5, 5).unwrap()),
        [o.to_string(), format!("S{s}"), format!("P{p}")]
    );
}

#[test]
fn timeline_without_an_epoch_returns_the_anchor_and_a_bad_id_is_an_error() {
    let (_dir, conn) = db();
    let backend = SqliteBackend { conn: &conn };
    let undated = row("5", Kind::Observation, PROJECT, None);
    assert_eq!(backend.timeline(&undated, 2, 2).unwrap(), vec![undated]);
    let bad = row("not-a-number", Kind::Observation, PROJECT, Some(EPOCH));
    assert_eq!(
        backend.timeline(&bad, 1, 1).unwrap_err(),
        "bad anchor id not-a-number"
    );
}

#[test]
fn fetch_returns_only_rows_whose_id_and_project_match() {
    let (_dir, mut conn) = db();
    let o = obs(&mut conn, PROJECT, "fetched", "FETCH_BODY", EPOCH);
    let s = summary(&mut conn, PROJECT, Some("fetched summary"), EPOCH + 1);
    let p = prompt(&mut conn, PROJECT, "prompt body", EPOCH + 2);
    let backend = SqliteBackend { conn: &conn };

    let o_ref = row(&o.to_string(), Kind::Observation, PROJECT, Some(EPOCH));
    let s_ref = row(&format!("S{s}"), Kind::Summary, PROJECT, Some(EPOCH + 1));
    let wrong_project = row(&o.to_string(), Kind::Observation, OTHER, Some(EPOCH));
    let missing = row("99999", Kind::Observation, PROJECT, Some(EPOCH));
    let prompt_ref = row(&format!("P{p}"), Kind::Prompt, PROJECT, Some(EPOCH + 2));
    let not_numeric = row("abc", Kind::Observation, PROJECT, Some(EPOCH));
    let details = backend
        .fetch(&[
            s_ref.clone(),
            o_ref.clone(),
            wrong_project,
            missing,
            prompt_ref,
            not_numeric,
        ])
        .unwrap();
    // Caller order is kept; unauthorized, absent, prompt and unparsable refs are dropped.
    assert_eq!(details.len(), 2, "{details:?}");
    assert_eq!(details[0].row, s_ref);
    assert!(details[0].content.contains("Learned: zephyr learned"));
    assert_eq!(details[1].row, o_ref);
    assert_eq!(details[1].content, "FETCH_BODY");
    assert!(!details[1].truncated);
    assert!(backend.fetch(&[]).unwrap().is_empty());
}

#[test]
fn backend_reports_sql_errors_as_strings() {
    let (_dir, conn) = db();
    let backend = SqliteBackend { conn: &conn };
    let anchor = row("1", Kind::Observation, PROJECT, Some(EPOCH));
    let refs = [
        row("1", Kind::Observation, PROJECT, Some(EPOCH)),
        row("S1", Kind::Summary, PROJECT, Some(EPOCH)),
    ];

    // Each kind's table gone in turn: the matching read fails, the error text is non-empty.
    conn.execute_batch("DROP TABLE user_prompts").unwrap();
    let e = backend.search("zephyr", None, 5).unwrap_err();
    assert!(e.contains("user_prompts"), "{e}");
    let e = backend.timeline(&anchor, 1, 1).unwrap_err();
    assert!(e.contains("user_prompts"), "{e}");

    conn.execute_batch("DROP TABLE summaries").unwrap();
    let e = backend.search("zephyr", None, 5).unwrap_err();
    assert!(e.contains("summaries"), "{e}");
    let e = backend.fetch(&refs).unwrap_err();
    assert!(e.contains("summaries"), "{e}");

    conn.execute_batch("DROP TABLE observations").unwrap();
    let e = backend.search("zephyr", None, 5).unwrap_err();
    assert!(e.contains("observations"), "{e}");
    let e = backend.fetch(&refs).unwrap_err();
    assert!(e.contains("observations"), "{e}");
    let e = observations_by_file(&conn, &["a.rs".to_string()], &[], 5).unwrap_err();
    assert!(e.to_string().contains("observations"), "{e}");
}
