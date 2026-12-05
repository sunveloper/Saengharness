//! Anvil step 1 (owner 2026-11-05, TODO.md "Spec — Anvil backend" §2/§2.1): the backend key
//! `harness` is renamed `anvil` (`harness:<p>` -> `anvil:<p>`), shown as **Anvil**. The old keys
//! and the old `[Harness]` label stay read aliases, never written; a schema step backfills the
//! stored rows once.

use std::fs;

use bot::harness::{backend_profile, canonical_key, profile_backend};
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
fn the_backend_is_anvil_and_shows_as_anvil() {
    assert_eq!(bot::backends::ANVIL, "anvil");
    assert_eq!(label("anvil"), "Anvil");
    assert_eq!(
        bot::dispatch::BACKENDS,
        ["anvil", "claude", "agy", "grok", "codex"]
    );
}

/// Without the alias in the table, `!harness` would fuzzy-match `!harnessnew` (0.82).
#[test]
fn the_old_shorthand_and_its_typos_switch_to_anvil() {
    use bot::dispatch::match_shorthand;
    assert_eq!(match_shorthand("harness"), Some("anvil"));
    assert_eq!(match_shorthand("harnes"), Some("anvil"));
    assert_eq!(match_shorthand("anvl"), Some("anvil"));
    assert_eq!(match_shorthand("harnessnew"), Some("harnessnew"));
    assert_eq!(match_shorthand("harnesnew"), Some("harnessnew"));
}

#[test]
fn an_old_harness_key_or_label_reads_as_anvil() {
    assert_eq!(
        label("harness"),
        "Anvil",
        "an old row renders the new label"
    );
    assert_eq!(backend_from_label("harness"), Some("anvil"));
    assert_eq!(backend_from_label(" Harness "), Some("anvil"));
    assert_eq!(backend_from_label("Anvil"), Some("anvil"));
    assert_eq!(backend_profile("anvil"), Some(None));
    assert_eq!(backend_profile("anvil:box"), Some(Some("box")));
    assert_eq!(backend_profile("harness"), Some(None), "old key read");
    assert_eq!(
        backend_profile("harness:box"),
        Some(Some("box")),
        "old key read"
    );
    assert_eq!(backend_profile("anvilx"), None);
    assert_eq!(backend_profile("harnessx"), None);
    assert_eq!(
        profile_backend("box"),
        "anvil:box",
        "only the new key is written"
    );
    assert_eq!(canonical_key("harness"), "anvil");
    assert_eq!(canonical_key("harness:box"), "anvil:box");
    assert_eq!(canonical_key("anvil:box"), "anvil:box");
    assert_eq!(canonical_key("claude"), "claude");
    assert_eq!(
        bot::prompt_eval::canonical_backend("harness:box").as_deref(),
        Some("anvil:box")
    );
}

#[test]
fn an_old_thread_name_binds_anvil_and_the_next_sync_relabels_it() {
    assert_eq!(
        parse_thread_name("[work][Harness][GLM-5.3]").backend,
        Some("anvil")
    );
    assert_eq!(
        sync("[work][Harness][GLM-5.3]", &after("anvil")).rename,
        Some("[work][Anvil]".to_owned())
    );
}

#[test]
fn an_old_backend_file_binds_anvil_and_only_anvil_is_written() {
    let (_dir, store) = store();
    fs::create_dir_all(store.dir(17)).expect("mkdir");
    fs::write(store.dir(17).join("backend.txt"), "harness").expect("write");
    assert_eq!(store.get_backend(17), "anvil");
    assert!(store.set_backend(18, "harness:box"), "old profile key read");
    assert_eq!(store.get_backend(18), "anvil");
    let stored = |cid: u64, file: &str| fs::read_to_string(store.dir(cid).join(file)).expect(file);
    assert_eq!(stored(18, "backend.txt"), "anvil");
    assert_eq!(stored(18, "profile.txt"), "box");
}

/// The backfill is a schema step: a db at the version before it gets its old rows rewritten
/// once; other keys and lookalikes stay. The step is found by its SQL, so later steps (the agy
/// rename came next) do not move it.
#[test]
fn the_backfill_step_rewrites_stored_harness_keys_once() {
    let dir = TempDir::new().expect("tempdir");
    let db = dir.path().join("bot.db");
    let all = bot::MIGRATIONS.steps;
    let step = all
        .iter()
        .position(|s| s.contains("WHERE backend = 'harness' OR backend LIKE 'harness:%'"))
        .expect("the anvil backfill step");
    let before = common::store::Migrations {
        crate_name: "bot",
        steps: &all[..step],
    };
    let conn = common::store::open(&db, &[before]).expect("open at the previous version");
    conn.execute_batch(
        "INSERT INTO transcript (channel_id, backend, prompt, result) VALUES
           (1, 'harness', 'p', 'r'), (1, 'claude', 'p', 'r'), (1, 'harnessx', 'p', 'r');
         INSERT INTO pending_jobs (job_id, channel_id, backend, prompt, output_file, error_file,
           started_at) VALUES ('j', 1, 'harness:cc', 'p', 'o', 'e', 0);
         INSERT INTO turn_usage (ts, channel_id, job_id, backend, input, output, cache_read,
           cache_write_5m, cache_write_1h, reasoning, calls, ms, status)
           VALUES (1, 1, 'j', 'harness:cc', 0, 0, 0, 0, 0, 0, 0, 0, 'ok');
         INSERT INTO lead (channel_id, enabled, primary_backend, fallback, fallback2, max_rounds,
           strategy) VALUES (1, 1, 'harness', 'harness:glm53', 'claude', 0, 'escalate');
         INSERT INTO kanban_boards (repo_path, name, backend, created_at, updated_at)
           VALUES ('C:/r', 'r', 'harness:cc', 0, 0);
         INSERT INTO kanban_cards (board_id, title, description, status, priority, backend,
           commit_policy, mode, status_since, created_at, updated_at)
           VALUES (1, 't', 'd', 'todo', 2, 'harness', 'none', 'job', 0, 0, 0);
         INSERT INTO feature_usage (day, name, count, first, last)
           VALUES ('2026-11-05', 'backend:harness', 2, 0, 0),
                  ('2026-11-05', 'backend:anvil', 1, 0, 0),
                  ('2026-11-04', 'backend:harness', 4, 0, 0);
         INSERT INTO eval_state (channel_id, body) VALUES (1,
           '{\"target\":\"harness:cc\",\"judge\":\"claude\",\"arms\":[{\"target\":\"harness\"}]}');",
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
        ["anvil", "claude", "harnessx"]
    );
    assert_eq!(col("SELECT backend FROM pending_jobs"), ["anvil:cc"]);
    assert_eq!(col("SELECT backend FROM turn_usage"), ["anvil:cc"]);
    assert_eq!(
        col("SELECT primary_backend || ' ' || fallback || ' ' || fallback2 FROM lead"),
        ["anvil anvil:glm53 claude"]
    );
    assert_eq!(col("SELECT backend FROM kanban_boards"), ["anvil:cc"]);
    assert_eq!(col("SELECT backend FROM kanban_cards"), ["anvil"]);
    assert_eq!(
        col("SELECT day || ' ' || name || ' ' || count FROM feature_usage ORDER BY day, name"),
        ["2026-11-04 backend:anvil 4", "2026-11-05 backend:anvil 3"],
        "a day holding both names keeps one row with the summed count"
    );
    assert_eq!(
        col("SELECT body FROM eval_state"),
        [r#"{"target":"anvil:cc","judge":"claude","arms":[{"target":"anvil"}]}"#]
    );
}
