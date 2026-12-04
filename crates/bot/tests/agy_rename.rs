//! Anvil spec step 2 (owner 2026-11-05, TODO.md "Spec — Anvil backend" §2/§2.1, §7.2): the
//! backend key `gemini` is renamed `agy`, still shown as **Gemini**. The old key, the thread's
//! old `gemini_model` / `gemini_effort` pins and old rows stay readable, never written; a schema
//! step backfills the stored rows once.

use crate::models_fake;

use std::fs;

use bot::model_resolve::{AGY, ModelStore, SOURCE_PIN, ThreadStore};
use bot::session::SessionStore;
use bot::thread_naming::{After, backend_from_label, label, parse_thread_name, sync};
use tempfile::TempDir;

fn after(backend: &str) -> After<'_> {
    After {
        backend,
        model: None,
        stored_session: None,
        invalidated: false,
        repo: None,
    }
}

fn store() -> (TempDir, SessionStore) {
    let dir = TempDir::new().expect("tempdir");
    let db = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).expect("db");
    let store = SessionStore::new(dir.path(), "claude", db);
    (dir, store)
}

#[test]
fn the_backend_is_agy_and_still_shows_as_gemini() {
    assert_eq!(AGY, "agy");
    assert_eq!(bot::agy::OLD_KEY, "gemini");
    // `agy` retired 2026-12-02: no live label in the table, but a stored row still shows it.
    assert_eq!(label("agy"), "Gemini");
    assert_eq!(bot::dispatch::BACKENDS, ["anvil", "claude"]);
}

#[test]
fn the_old_shorthand_and_its_typos_switch_to_agy() {
    use bot::dispatch::match_shorthand;
    assert_eq!(match_shorthand("gemini"), Some("agy"));
    assert_eq!(match_shorthand("gmeini"), Some("agy"));
    // Gemini retired 2026-12-02: `!agy` is no longer a shorthand (the old `gemini` key still is).
    assert_eq!(match_shorthand("agy"), None);
    assert_eq!(
        match_shorthand("harness"),
        Some("anvil"),
        "step 1 alias kept"
    );
}
#[test]
fn an_old_gemini_key_or_label_reads_as_agy() {
    // `agy` holds no list entry any more, but a stored key still renders its label.
    assert_eq!(label("agy"), "Gemini");
    assert_eq!(backend_from_label("gemini"), Some("agy"));
    assert_eq!(backend_from_label(" Gemini "), Some("agy"));
    // `agy` is no list entry any more, but a stored key still resolves (2026-12-02).
    assert_eq!(backend_from_label("AGY"), Some("agy"));
    assert_eq!(bot::harness::canonical_key("gemini"), "agy");
    assert_eq!(bot::harness::canonical_key("geminix"), "geminix");
    assert_eq!(
        bot::prompt_eval::canonical_backend("Gemini").as_deref(),
        Some("agy")
    );
    assert_eq!(bot::prompt_eval::DEFAULT_JUDGE, "agy");
}

#[test]
fn an_old_thread_name_binds_agy_and_keeps_its_name() {
    assert_eq!(parse_thread_name("[work][Gemini]").backend, Some("agy"));
    assert_eq!(sync("[work][Gemini]", &after("agy")).rename, None);
}

#[test]
fn an_old_backend_file_binds_agy_and_only_agy_is_written() {
    let (_dir, store) = store();
    fs::create_dir_all(store.dir(17)).expect("mkdir");
    fs::write(store.dir(17).join("backend.txt"), "gemini").expect("write");
    assert_eq!(store.get_backend(17), "agy");
    assert!(store.set_backend(18, "gemini"), "old key read");
    assert_eq!(store.get_backend(18), "agy");
    let stored = fs::read_to_string(store.dir(18).join("backend.txt")).expect("backend.txt");
    assert_eq!(stored, "agy");
}

/// A thread pinned before the rename keeps its first model and effort: the old
/// `gemini_model` / `gemini_effort` pins are read, and no `agy_*` copy is written over them.
#[test]
fn an_old_thread_pin_keeps_its_model_and_effort() {
    let e = models_fake::env("env-agy");
    e.agy.set(Some("Gemini 4 Argon"), None).unwrap();
    e.threads.raw_write(7, "gemini_model", "gemini-3.8-flash");
    e.threads.raw_write(7, "gemini_effort", "high");
    let p = e.models.resolve(AGY, 7, true, None);
    assert_eq!(
        (p.model.as_deref(), p.effort.as_deref(), p.source),
        (Some("gemini-3.8-flash"), Some("high"), SOURCE_PIN)
    );
    assert_eq!(
        e.threads.read_pin(7, "agy_model"),
        None,
        "nothing re-pinned"
    );
    let fresh = e.models.resolve(AGY, 8, true, None);
    assert_eq!(fresh.model.as_deref(), Some("Gemini 4 Argon"));
    assert_eq!(
        e.threads.file(8, "agy_model").as_deref(),
        Some("Gemini 4 Argon"),
        "a new pin uses the new key"
    );
    assert_eq!(e.threads.file(8, "gemini_model"), None);
}

/// The backfill is a schema step: a db at the version before it gets its old rows rewritten
/// once; other keys and lookalikes stay. The step is found by its SQL, so later steps do not
/// move it.
#[test]
fn the_backfill_step_rewrites_stored_gemini_keys_once() {
    let dir = TempDir::new().expect("tempdir");
    let db = dir.path().join("bot.db");
    let all = bot::MIGRATIONS.steps;
    let step = all
        .iter()
        .position(|s| s.contains("SET backend = 'agy' WHERE backend = 'gemini'"))
        .expect("the agy backfill step");
    let before = common::store::Migrations {
        crate_name: "bot",
        steps: &all[..step],
    };
    let conn = common::store::open(&db, &[before]).expect("open at the previous version");
    conn.execute_batch(
        "INSERT INTO transcript (channel_id, backend, prompt, result) VALUES
           (1, 'gemini', 'p', 'r'), (1, 'claude', 'p', 'r'), (1, 'geminix', 'p', 'r');
         INSERT INTO pending_jobs (job_id, channel_id, backend, prompt, output_file, error_file,
           started_at) VALUES ('j', 1, 'gemini', 'p', 'o', 'e', 0);
         INSERT INTO turn_usage (ts, channel_id, job_id, backend, input, output, cache_read,
           cache_write_5m, cache_write_1h, reasoning, calls, ms, status)
           VALUES (1, 1, 'j', 'gemini', 0, 0, 0, 0, 0, 0, 0, 0, 'ok');
         INSERT INTO lead (channel_id, enabled, primary_backend, fallback, fallback2, max_rounds,
           strategy) VALUES (1, 1, 'gemini', 'anvil:glm53', 'gemini', 0, 'escalate');
         INSERT INTO kanban_boards (repo_path, name, backend, created_at, updated_at)
           VALUES ('C:/r', 'r', 'gemini', 0, 0);
         INSERT INTO kanban_cards (board_id, title, description, status, priority, backend,
           commit_policy, mode, status_since, created_at, updated_at)
           VALUES (1, 't', 'd', 'todo', 2, 'gemini', 'none', 'job', 0, 0, 0);
         INSERT INTO feature_usage (day, name, count, first, last)
           VALUES ('2026-11-05', 'backend:gemini', 2, 0, 0),
                  ('2026-11-05', 'backend:agy', 1, 0, 0),
                  ('2026-11-04', 'backend:gemini', 4, 0, 0),
                  ('2026-11-04', 'short:gemini', 1, 0, 0);
         INSERT INTO eval_state (channel_id, body) VALUES (1,
           '{\"target\":\"anvil:cc\",\"judge\":\"gemini\",\"arms\":[{\"name\":\"gemini\",\"target\":\"gemini\"}]}');",
    )
    .expect("old rows");
    drop(conn);
    let conn = common::store::open(&db, &[bot::MIGRATIONS]).expect("migrate");
    let col = |sql: &str| -> Vec<String> {
        let mut stmt = conn.prepare(sql).expect(sql);
        stmt.query_map([], |r| r.get::<_, String>(0))
            .expect(sql)
            .map(|v| v.expect(sql))
            .collect()
    };
    assert_eq!(
        col("SELECT backend FROM transcript ORDER BY id"),
        ["agy", "claude", "geminix"]
    );
    assert_eq!(col("SELECT backend FROM pending_jobs"), ["agy"]);
    assert_eq!(col("SELECT backend FROM turn_usage"), ["agy"]);
    assert_eq!(
        col("SELECT primary_backend || ' ' || fallback || ' ' || fallback2 FROM lead"),
        ["agy anvil:glm53 agy"]
    );
    assert_eq!(col("SELECT backend FROM kanban_boards"), ["agy"]);
    assert_eq!(col("SELECT backend FROM kanban_cards"), ["agy"]);
    assert_eq!(
        col("SELECT day || ' ' || name || ' ' || count FROM feature_usage ORDER BY day, name"),
        [
            "2026-11-04 backend:agy 4",
            "2026-11-04 short:gemini 1",
            "2026-11-05 backend:agy 3"
        ],
        "a day holding both names keeps one row with the summed count"
    );
    assert_eq!(
        col("SELECT body FROM eval_state"),
        [r#"{"target":"anvil:cc","judge":"agy","arms":[{"name":"gemini","target":"agy"}]}"#],
        "only the backend fields change; an arm named gemini keeps its name"
    );
}
