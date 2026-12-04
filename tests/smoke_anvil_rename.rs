//! Live smokes S11.130 + S11.131 (docs/smoke-checks.md, TODO.md "Spec — Anvil backend" step 1):
//! the backend key `harness` renamed `anvil`, shown as **Anvil**.
//! S11.130: the real Anvil backfill (last `bot::MIGRATIONS` step) on a `VACUUM INTO` snapshot of
//! the installed bot's `saengharness.db` (the live file is only read): every stored `harness` /
//! `harness:<p>` backend key in the bot tables is gone afterwards, the row counts are unchanged and
//! a second open changes nothing. Skips when the installed db is missing. No Discord.
//! S11.131: a real Discord thread in the test channel named the old way `[smoke][Harness][m]`;
//! `parse_thread_name` binds it to `anvil`, `sync_thread_name` renames it through the real `Out`
//! and the name read back from Discord is `[smoke][Anvil][m]`. Deletes the thread and its
//! starter. Unverified: a real client view. Needs `DISCORD_BOT_TOKEN` and the test channel in
//! `.dev/config.toml`; refuses env `DISCORD_CHANNEL_ID` (the hosting bot's channel).
//! S11.133 (the `[harness]` table renamed `[anvil]`, owner 2026-11-05): the real startup repair
//! (`repair::repair` with this exe's embedded defaults) on a copy of the installed bot's
//! `config.toml` (the live file is only read): the copy loses its `[harness]` header, every setting
//! (flattened name and value, compared by hash, never printed) still reads the same except the keys
//! repair adds, and a second repair changes nothing. Skips when the installed config is missing.
//! Run: `cargo test --test all smoke_anvil_rename:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{Message, MessageRef, Out, Twilight};
use bot::thread_naming::{After, parse_thread_name, sync_thread_name};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

/// (table, column) pairs that hold a backend key.
const KEY_COLUMNS: [(&str, &str); 8] = [
    ("transcript", "backend"),
    ("pending_jobs", "backend"),
    ("turn_usage", "backend"),
    ("kanban_boards", "backend"),
    ("kanban_cards", "backend"),
    ("lead", "primary_backend"),
    ("lead", "fallback"),
    ("lead", "fallback2"),
];

fn count(conn: &rusqlite::Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap_or(-1)
}

/// `(old keys left, rows per table)` over [`KEY_COLUMNS`]; -1 = the table is missing.
fn census(conn: &rusqlite::Connection) -> (i64, Vec<i64>) {
    let old: i64 = KEY_COLUMNS
        .iter()
        .map(|(t, c)| {
            count(
                conn,
                &format!("SELECT COUNT(*) FROM {t} WHERE {c} = 'harness' OR {c} LIKE 'harness:%'"),
            )
            .max(0)
        })
        .sum();
    let rows = KEY_COLUMNS
        .iter()
        .map(|(t, _)| count(conn, &format!("SELECT COUNT(*) FROM {t}")))
        .collect();
    (old, rows)
}

#[test]
#[ignore = "live: reads the installed bot db (snapshot); run with --ignored"]
fn the_backfill_on_a_snapshot_of_the_real_db_leaves_no_old_key() {
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let live = Path::new(&local)
        .join("Saengharness")
        .join("saengharness.db");
    if !live.exists() {
        println!("S11.130 skipped: no {}", live.display());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("saengharness.db");
    let source =
        rusqlite::Connection::open_with_flags(&live, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    source
        .execute("VACUUM INTO ?1", [copy.to_string_lossy()])
        .unwrap();
    drop(source);
    let before = census(&rusqlite::Connection::open(&copy).unwrap());
    let started = Instant::now();
    let conn = common::store::open(&copy, &[memory::MIGRATIONS, bot::MIGRATIONS]).expect("migrate");
    let ms = started.elapsed().as_millis();
    let after = census(&conn);
    let anvil: i64 = KEY_COLUMNS
        .iter()
        .map(|(t, c)| {
            count(
                &conn,
                &format!("SELECT COUNT(*) FROM {t} WHERE {c} = 'anvil' OR {c} LIKE 'anvil:%'"),
            )
            .max(0)
        })
        .sum();
    drop(conn);
    let again = common::store::open(&copy, &[memory::MIGRATIONS, bot::MIGRATIONS]).expect("reopen");
    let second = census(&again);
    println!(
        "S11.130: old keys {} -> {}, anvil keys after {anvil}, rows {:?}, migrate {ms} ms",
        before.0, after.0, after.1
    );
    assert_eq!(after.0, 0, "old keys left after the backfill");
    assert_eq!(before.1, after.1, "row counts changed");
    assert_eq!(second, after, "a second open changed something");
}

/// The settings a config file loads to, as `(name, hash of value)`: values are secrets.
fn loaded(path: &Path) -> std::collections::BTreeMap<String, u64> {
    use std::hash::{Hash, Hasher};
    let settings = config::load(path, |_| None).expect("the copy loads");
    settings
        .file_values()
        .map(|(name, value)| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            value.hash(&mut h);
            (name.to_owned(), h.finish())
        })
        .collect()
}

/// `[section]` headers of a config text, trimmed.
fn headers(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with('['))
        .map(str::to_owned)
        .collect()
}

#[test]
#[ignore = "live: reads the installed bot config (copy); run with --ignored"]
fn repair_renames_the_installed_harness_table_and_keeps_every_setting() {
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let live = Path::new(&local).join("Saengharness").join("config.toml");
    if !live.exists() {
        println!("S11.133 skipped: no {}", live.display());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("config.toml");
    std::fs::copy(&live, &copy).unwrap();
    let old_headers = headers(&copy);
    let before = loaded(&copy);
    let started = Instant::now();
    let changes =
        config::repair::repair(&copy, &config::repair::embedded(), "smoke").expect("repair");
    let ms = started.elapsed().as_millis();
    let (renamed, added): (Vec<&String>, Vec<&String>) =
        changes.iter().partition(|c| config::repair::is_rename(c));
    let after = loaded(&copy);
    let new_headers = headers(&copy);
    println!(
        "S11.133: renamed {renamed:?}, added {} key(s), {} setting(s) before / {} after, \
         [harness] {} -> {}, [anvil] {} -> {}, {ms} ms",
        added.len(),
        before.len(),
        after.len(),
        old_headers.iter().filter(|h| *h == "[harness]").count(),
        new_headers.iter().filter(|h| *h == "[harness]").count(),
        old_headers.iter().filter(|h| *h == "[anvil]").count(),
        new_headers.iter().filter(|h| *h == "[anvil]").count(),
    );
    assert!(
        !new_headers.iter().any(|h| h == "[harness]"),
        "the old header is gone"
    );
    assert!(new_headers.iter().any(|h| h == "[anvil]"));
    if old_headers.iter().any(|h| h == "[harness]") {
        assert_eq!(renamed, ["[harness] -> [anvil]"]);
    }
    // Every setting the file had reads the same; only the keys repair added are new.
    for (name, value) in &before {
        assert_eq!(after.get(name), Some(value), "{name} changed");
    }
    assert_eq!(
        after.len(),
        before.len() + added.len(),
        "only added keys are new"
    );
    let again = config::repair::repair(&copy, &config::repair::embedded(), "smoke2").unwrap();
    assert!(again.is_empty(), "a second repair changed: {again:?}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: a real Discord thread in the test channel; run with --ignored"]
async fn an_old_harness_thread_name_is_renamed_anvil_in_discord() {
    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel: Id<ChannelMarker> = Id::new(channel.trim().parse().expect("test channel id"));

    let started = Instant::now();
    let out = Out::new(
        Arc::new(Twilight::new(token.clone())),
        SharedRedactor::default(),
    );
    let starter = out
        .send(
            channel,
            &Message {
                content: "smoke S11.131: Anvil rename".to_owned(),
                ..Message::default()
            },
        )
        .await
        .expect("starter message");
    let starter = MessageRef {
        channel,
        message: starter,
    };
    let old = "[smoke][Harness][m]";
    let thread = out
        .create_thread_from_message(starter, old)
        .await
        .expect("create thread");
    let bound = parse_thread_name(old).backend;
    let after = After {
        backend: bound.unwrap_or_default(),
        model: Some("m"),
        stored_session: None,
        invalidated: false,
        repo: None,
    };
    let pin = sync_thread_name(&out, thread, old, &after).await;
    let name = twilight_http::Client::new(token)
        .channel(thread)
        .await
        .expect("read thread")
        .model()
        .await
        .expect("decode thread")
        .name;
    let _ = out.delete_channel(thread).await; // silent-ok: best-effort cleanup of the smoke thread
    let _ = out.delete(starter).await; // silent-ok: best-effort cleanup of the starter
    println!(
        "S11.131: bound {bound:?}, name read back {name:?}, {} ms",
        started.elapsed().as_millis()
    );
    assert_eq!(bound, Some("anvil"));
    assert_eq!(pin, None, "a model box is never a session pin");
    assert_eq!(name.as_deref(), Some("[smoke][Anvil][m]"));
}
