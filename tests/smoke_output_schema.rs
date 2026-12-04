//! Live smoke: the per-thread output schema end to end on a real temp session dir. The
//! `!output-schema` store path (parse → pretty file → reload), the turn prompt block, a real
//! reply's valid marker line validated and stored as `last_output.json`, a wrong-typed line
//! feeding back the exact expected form through the real marker-feedback block, `strip` on the
//! shown reply, and the goal-loop prompt carrying the stored JSON verbatim. No Discord, no
//! API, no `.dev` config; the Discord command dispatch and the card render are unit-tested
//! (commands/summary) — unverified here.
//! Run: `cargo test --test all smoke_output_schema:: -- --ignored --nocapture`
//! (docs/dev-scripts.md#smoke).

use std::time::Instant;

fn sessions_dir(tmp: &std::path::Path) -> std::path::PathBuf {
    let dir = bot::session::sessions_dir(tmp).join("424242");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
#[ignore = "live smoke: real files; cargo test --test all smoke_output_schema:: -- --ignored"]
fn the_schema_lives_through_the_command_path_and_a_valid_line_stores_the_output() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let dir = sessions_dir(tmp.path());

    // The `!output-schema` path: parse, store, reload; `clear` twice.
    assert!(bot::output_schema::load_schema(&dir).is_none());
    let schema = bot::output_schema::parse_schema(r#"{"count": "number", "ok": "boolean"}"#)
        .expect("schema parsed");
    bot::output_schema::store_schema(&dir, &schema).expect("stored");
    assert_eq!(bot::output_schema::load_schema(&dir), Some(schema.clone()));
    println!(
        "schema file:\n{}",
        std::fs::read_to_string(bot::output_schema::schema_path(&dir)).unwrap()
    );
    // Bad input refused with the accepted shape in the message.
    let refused = bot::output_schema::parse_schema(r#"{"count": "int"}"#).unwrap_err();
    assert!(
        refused.contains("string|number|boolean|array|object|any"),
        "{refused}"
    );
    assert!(bot::output_schema::clear_schema(&dir), "cleared");
    assert!(!bot::output_schema::clear_schema(&dir), "second clear");
    bot::output_schema::store_schema(&dir, &schema).expect("stored again");

    // The prompt block the turn carries.
    let block = bot::output_schema::block(&schema);
    println!("--- prompt block\n{block}\n---");
    assert!(block.starts_with("[Structured output"));
    assert!(block.contains("- \"count\": number") && block.contains("- \"ok\": boolean"));

    // A real-shaped reply: the valid line validates, stores, and strips from the shown text.
    let reply =
        "Counted 3 successes.\nSAENGHARNESS_OUTPUT {\"data\": {\"count\": 3, \"ok\": true}}";
    let json = bot::output_schema::take(reply, &schema).expect("validated");
    std::fs::write(bot::output_schema::last_output_path(&dir), &json).expect("written");
    assert_eq!(json, r#"{"count":3,"ok":true}"#);
    assert!(!bot::output_schema::strip(reply).contains(bot::output_schema::MARKER));
    println!(
        "last_output.json: {json}; card line {}",
        bot::output_schema::card_line(2)
    );

    // A wrong-typed line feeds back the exact expected form for the next turn.
    let bad = "SAENGHARNESS_OUTPUT {\"data\": {\"count\": \"three\", \"ok\": true}}";
    let problem = bot::output_schema::take(bad, &schema).unwrap_err();
    let got = bot::output_schema::marker_line(bad).unwrap().1;
    let feedback =
        bot::marker_feedback::block(&[(got, bot::output_schema::expected_form(&schema))])
            .expect("feedback");
    println!("--- feedback block ({problem})\n{feedback}\n---");
    assert!(feedback.contains("expected: SAENGHARNESS_OUTPUT {\"data\": {\"count\": number,"));
    assert!(feedback.contains("- got: SAENGHARNESS_OUTPUT {\"data\": {\"count\": \"three\""));

    // An empty reply has no last line to quote: the got side is empty, the expected form intact
    // (the jobs turn's `unwrap_or_default` arm, pinned by jobs::an_empty_reply...).
    let empty_feedback =
        bot::marker_feedback::block(&[(String::new(), bot::output_schema::expected_form(&schema))])
            .expect("feedback");
    assert!(empty_feedback.contains("- got: \n"), "{empty_feedback}");
    println!("--- empty-reply feedback block\n{empty_feedback}\n---");

    // The goal-loop prompt carries the stored JSON verbatim.
    let goal_prompt = format!(
        "loop{}\n{}",
        "check",
        bot::output_schema::goal_output_block(&dir)
    );
    println!(
        "--- goal-loop prompt tail\n{}\n---",
        bot::output_schema::goal_output_block(&dir)
    );
    assert!(
        goal_prompt.contains(
            "Validated structured output of the last turn (last_output.json):\n{\"count\":3,\"ok\":true}"
        ),
        "{goal_prompt}"
    );
    // A cleared schema leaves the file but the goal loop no longer reads it; a rejected turn
    // drops the file, so an older turn's values never pass as the last turn's.
    bot::output_schema::clear_schema(&dir);
    assert_eq!(
        bot::output_schema::goal_output_block(&dir),
        "",
        "cleared schema"
    );
    bot::output_schema::store_schema(&dir, &schema).expect("stored for the drop step");
    assert!(
        bot::output_schema::drop_last_output(&dir),
        "rejected turn drops it"
    );
    assert_eq!(
        bot::output_schema::goal_output_block(&dir),
        "",
        "dropped output"
    );
    println!("stale guard: cleared schema and dropped output both give no goal block");
    // 2026-11-23 audit: the real post-turn step (`post_turn`, what jobs.rs runs in
    // spawn_blocking) on the real dir, with a nullable key and prose that names the marker.
    let nullable = bot::output_schema::parse_schema(r#"{"count": "number", "pr": "number?"}"#)
        .expect("nullable schema");
    bot::output_schema::store_schema(&dir, &nullable).expect("stored nullable");
    println!(
        "nullable schema file:\n{}",
        std::fs::read_to_string(bot::output_schema::schema_path(&dir)).unwrap()
    );
    assert_eq!(bot::output_schema::load_schema(&dir), Some(nullable));
    let reply = "Ran it; the SAENGHARNESS_OUTPUT line follows.\nSAENGHARNESS_OUTPUT {\"data\": {\"count\": 4, \"pr\": null}}";
    match bot::output_schema::post_turn(&dir, reply) {
        bot::output_schema::PostTurn::Stored { shown, keys } => {
            println!("post_turn stored {keys} keys, shown: {shown:?}");
            assert_eq!(shown, "Ran it; the SAENGHARNESS_OUTPUT line follows.");
            assert_eq!(keys, 2);
        }
        other => panic!("expected Stored, got {other:?}"),
    }
    assert_eq!(
        std::fs::read_to_string(bot::output_schema::last_output_path(&dir)).unwrap(),
        r#"{"count":4,"pr":null}"#
    );
    match bot::output_schema::post_turn(&dir, "only prose about SAENGHARNESS_OUTPUT here") {
        bot::output_schema::PostTurn::Rejected { got, dropped, .. } => {
            println!("post_turn rejected prose, got {got:?}, dropped {dropped}");
            assert!(dropped, "the older output is removed");
        }
        other => panic!("expected Rejected, got {other:?}"),
    }
    // No file = no block.
    assert_eq!(
        bot::output_schema::goal_output_block(&sessions_dir(&tempfile::tempdir().unwrap().path())),
        ""
    );
    println!("ok in {:?}", started.elapsed());
}
