//! Live smoke: the SQLite mem-search backend (`memory::lookup`) over a real on-disk memory DB
//! in a temp dir. Rows of all three kinds are written through the store, the DB is closed and
//! reopened (what a restarted bot sees), then the 3-step `mem_search` walks index -> context
//! -> details through `SqliteBackend`, and `observations_by_file` answers by path.
//! No network, no Discord. Run: `cargo test --test all smoke_memory_lookup:: -- --ignored
//! --nocapture` (docs/dev-scripts.md#smoke).

use common::store::open;
use memory::lookup::{SqliteBackend, observations_by_file};
use memory::mem_search::{Error, MemSearch, render};
use memory::store::{
    NewObservation, NewSummary, NewUserPrompt, insert_observation, insert_summary,
    insert_user_prompt,
};
use serde_json::json;

const PROJECT: &str = "smoke-lookup";
const SCOPE: &str = "smoke/lookup";
// 2026-10-08T12:00:00Z
const EPOCH: i64 = 1_791_460_800_000;

#[test]
#[ignore = "live: real SQLite file in a temp dir; run with --ignored"]
fn mem_search_walks_a_reopened_sqlite_file_through_the_backend() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let (obs_id, sum_id) = {
        let mut conn = open(&path, &[memory::MIGRATIONS]).unwrap();
        let obs_id = insert_observation(
            &mut conn,
            &NewObservation {
                memory_session_id: "s-smoke".into(),
                project: PROJECT.into(),
                obs_type: "decision".into(),
                title: "Quartz cache eviction fixed".into(),
                narrative: Some("SMOKE_QUARTZ_BODY".into()),
                files_modified: vec![r"C:\repo\src\cache.rs".into()],
                created_at_epoch: Some(EPOCH),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
        let sum_id = insert_summary(
            &mut conn,
            &NewSummary {
                memory_session_id: "s-smoke".into(),
                project: PROJECT.into(),
                request: Some("Quartz cache plan".into()),
                learned: Some("SMOKE_SUMMARY_LEARNED".into()),
                created_at_epoch: Some(EPOCH + 1),
                ..Default::default()
            },
        )
        .unwrap();
        insert_user_prompt(
            &mut conn,
            &NewUserPrompt {
                content_session_id: "c-smoke".into(),
                memory_session_id: "s-smoke".into(),
                project: PROJECT.into(),
                prompt_number: 1,
                prompt_text: "why is the quartz cache evicting early".into(),
                created_at_epoch: Some(EPOCH + 2),
            },
        )
        .unwrap();
        (obs_id, sum_id)
    };

    let conn = open(&path, &[memory::MIGRATIONS]).unwrap();
    let backend = SqliteBackend { conn: &conn };
    let search = MemSearch::new([9u8; 32]);

    let first = search
        .run(
            &backend,
            SCOPE,
            &json!({"query": "quartz cache", "project": PROJECT}),
        )
        .unwrap();
    let found: Vec<&str> = first.index.iter().map(|r| r.id.as_str()).collect();
    println!("step 1 index: {found:?}");
    assert!(found.contains(&obs_id.to_string().as_str()));
    assert!(found.contains(&format!("S{sum_id}").as_str()));
    assert!(found.iter().any(|id| id.starts_with('P')), "{found:?}");

    let second = search
        .run(
            &backend,
            SCOPE,
            &json!({"continuation": first.continuation, "selectedIds": [obs_id.to_string()]}),
        )
        .unwrap();
    println!("step 2 context: {}", second.index.len());
    assert_eq!(second.step, 2);
    assert_eq!(second.index.len(), 3, "{:?}", second.index);

    let third = search
        .run(
            &backend,
            SCOPE,
            &json!({"continuation": second.continuation, "selectedIds": [obs_id.to_string(), format!("S{sum_id}")]}),
        )
        .unwrap();
    assert_eq!(third.step, 3);
    let bodies: String = third
        .observations
        .iter()
        .map(|d| d.content.clone())
        .collect();
    println!("step 3 details: {bodies:?}");
    assert!(bodies.contains("SMOKE_QUARTZ_BODY"), "{bodies}");
    assert!(bodies.contains("SMOKE_SUMMARY_LEARNED"), "{bodies}");

    let by_file = observations_by_file(
        &conn,
        &["C:/repo/src/cache.rs/".into()],
        &[PROJECT.to_uppercase()],
        5,
    )
    .unwrap();
    assert_eq!(by_file.iter().map(|o| o.id).collect::<Vec<_>>(), [obs_id]);

    // Paths beyond the happy walk, on the same reopened file.
    let prompt_id = found
        .iter()
        .find(|id| id.starts_with('P'))
        .unwrap()
        .to_string();
    let ctx_cursor = search
        .run(
            &backend,
            SCOPE,
            &json!({"continuation": first.continuation, "selectedIds": [obs_id]}),
        )
        .unwrap();
    // A prompt only supplies context: step 3 refuses to fetch it.
    let refused = search
        .run(
            &backend,
            SCOPE,
            &json!({"continuation": ctx_cursor.continuation, "selectedIds": [prompt_id]}),
        )
        .unwrap_err();
    println!("step 3 prompt refusal: {refused}");
    assert!(matches!(
        refused,
        Error::Contract {
            code: "invalid_selection",
            ..
        }
    ));
    // Another engine (a restarted bot) cannot use this engine's cursor.
    let restarted = MemSearch::random()
        .run(
            &backend,
            SCOPE,
            &json!({"continuation": ctx_cursor.continuation, "selectedIds": [obs_id.to_string()]}),
        )
        .unwrap_err();
    assert_eq!(restarted.code(), "invalid_continuation");
    // Auto mode over the real file: stop words are dropped, the best hit is fetched.
    let auto = search
        .run(
            &backend,
            SCOPE,
            &json!({"query": "what is the quartz cache", "project": PROJECT, "mode": "auto", "maxDetails": 2}),
        )
        .unwrap();
    let text = render(&auto);
    println!(
        "auto trace: {:?}
{text}",
        auto.trace
    );
    assert!(auto.complete && !auto.observations.is_empty());
    assert!(
        text.contains("Automatic search: index → context → selected details."),
        "{text}"
    );
    assert!(
        text.contains("SMOKE_QUARTZ_BODY") || text.contains("SMOKE_SUMMARY_LEARNED"),
        "{text}"
    );
    // A tool call with nothing stored for the query says so, without a continuation.
    let (none, is_error) = search.tool_result(
        &backend,
        SCOPE,
        &json!({"query": "zzzunmatched", "project": PROJECT}),
    );
    println!("no hit: {none}");
    assert!(
        !is_error && none.contains("No matching memories found."),
        "{none}"
    );
}
