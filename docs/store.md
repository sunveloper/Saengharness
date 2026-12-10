# SQLite store

- Where: `crates/common/src/store.rs` (`common::store`): `open(path, &[Migrations]) -> Result<Connection, StoreError>` (:62), `write` (:149), `Migrations { crate_name, steps }` (:24), `StoreError` (:30), `BUSY_TIMEOUT` = 5 s (:15), `WRITE_ATTEMPTS` = 3 (:17).
- Rules: [spikes S3](spikes.md#s3-fts5-trigram-like-fallback-wal-concurrent-writers) store rules 1-5, measured on SQLite 3.53.2. Design: [architecture](architecture.md#storage).
- DB files: `Paths.db` = `<data>/saengharness.db`, `Paths.ctx_db` = `<data>/ctx.db` ([config](config.md#config-file-and-data-dir-pathsrs)).
- Dependency: rusqlite 0.40.2, feature `bundled` only (`crates/common/Cargo.toml:9`).
- Tests: `crates/common/tests/store_migrations.rs`. Callers: [lifecycle](lifecycle.md) (`Bot::assemble` opens `Paths.db` for the outbox and the cards; the start purge and the restart open it for the restart marker).

## Opening (`store::open`)
1. `create_dir_all(parent)` (skipped for an empty parent); failure = `StoreError::Io` naming the dir.
2. `Connection::open`, then `busy_timeout(BUSY_TIMEOUT)` = 5000 ms, set explicitly (S3 rule 1).
3. `PRAGMA journal_mode=WAL`, busy-retried like `write` (up to 3 runs): the switch upgrades to the write lock without the busy handler (`sqlite3BtreeSetVersion`), so of two connections switching a fresh file together one gets SQLITE_BUSY without waiting; its rerun waits for the other's commit.
4. Result must equal `wal` (any case), else `NotWal`.
5. `PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA journal_size_limit=4194304;`
6. `set_transaction_behavior(TransactionBehavior::Immediate)`: from here every `conn.transaction()` is `BEGIN IMMEDIATE`.
7. Migrations, crate by crate in slice order (below).
- `store::open_read_only(path)`: `SQLITE_OPEN_READ_ONLY | NO_MUTEX`, busy timeout; no create, no pragmas, no migrations (`saengharness diag thread`). Missing file = `StoreError::Sqlite`.

## Shared connection (`Db`)
- `common::store::Db(Mutex<Connection>)`: `Db::new(conn)`, `Db::open(path, migrations)` (= `open` + `new`), `conn()` -> `MutexGuard<'_, Connection>`, `lock().unwrap_or_else(PoisonError::into_inner)`: a panic under the lock leaves the connection usable (SQLite rolled back any open transaction when the guard dropped). Lock scope = the guard's life: `store::write(&mut db.conn(), ..)` holds it for the whole transaction.
- Holders (ROADMAP §5.8, 2026-11-23): agy `DbStore`, budget, cards (`Cards::conn` stays a `pub(crate)` delegate for explorer/held_notice), dashboard, `UsageBoard.conn` (pub), feature_usage, gate, goal, kanban, learning, live_progress, loop_runs, lounge, memory_api, memory_inject, memory_ui, outbox, preference, prompt_eval, session pending, skills, turn_usage, update, `verify_gate::SystemDeps.conn` (pub), work, memory `queue::Queue` (`Arc<Db>`, cloned into `spawn_blocking`).
- Not migrated, on purpose: `claude::account::Accounts` (`lock().unwrap()`: panics on poison), `report::Daily` (poison = `used_today` false, no `last_report_at`, ERROR `state lock poisoned`).

## Writes
- `store::write(&mut conn, |tx| …)`: `BEGIN IMMEDIATE`, runs the closure, commits. Busy (`sqlite_error_code() == Some(ErrorCode::DatabaseBusy)`: code 5 and its extended codes, e.g. 517 `SQLITE_BUSY_SNAPSHOT`): the transaction rolls back and the whole closure reruns, at most `WRITE_ATTEMPTS` = 3 runs in total. Any other error rolls back and returns at once. The `rusqlite::Error` comes back unchanged (no path).
- No sleep between runs: each `BEGIN IMMEDIATE` already waits up to the busy timeout.
- Each rerun warns `store: database busy, retrying` attempt, max (`WRITE_ATTEMPTS`), error: attempt 1, then 2; the third failure is returned. Open's WAL switch does not use `WRITE_ATTEMPTS`: SQLite skips the busy handler on its read-to-write upgrade, so a second connection switching a fresh file gets `SQLITE_BUSY` at once; `open` reruns `PRAGMA journal_mode=WAL` with a sleep of 5 ms x attempt (cap 100 ms) until `BUSY_TIMEOUT` has elapsed, WARN `op=store.open step=wal attempt error`, ERROR on the final failure. Guard test: `many_connections_first_open_at_once_all_succeed`.
- Plain `conn.transaction()` is IMMEDIATE too, but not retried. Autocommit single-statement writes are fine; WAL readers never block (S3 rule 4).
- Never write inside a DEFERRED `BEGIN` or an outermost `savepoint()`: a read-then-write fails at once with `database is locked`, because the busy timeout never runs while the connection holds a read snapshot (module doc, S3 rule 2).
- Never write while a `SELECT` on the same connection is still stepping: collect the rows first (S3 rule 3).
- Bind `i64`: `u64`/`usize` are not `ToSql` without rusqlite feature `fallible_uint`.

## Migrations (private `store::migrate`)
- Table: `CREATE TABLE IF NOT EXISTS schema_version (crate TEXT PRIMARY KEY, version INTEGER NOT NULL);`
- Per crate, one IMMEDIATE transaction: create the table if missing; read `version` (no row = 0); `found > steps.len()` = `TooNew`; equal = nothing (transaction dropped, so rolled back); else run `steps[found..]`, one `execute_batch` each, upsert `version = steps.len()` (`INSERT … ON CONFLICT (crate) DO UPDATE SET version = excluded.version`), commit.
- Stored version negative (corrupt): read as 0, every step reruns (a non-idempotent step then fails).
- Not busy-retried: the lock wait is the busy timeout, then `StoreError::Sqlite`. Every `open` takes the write lock once per crate, even when up to date.

## Adding a migration
1. One constant per crate (`bot::MIGRATIONS` in `crates/bot/src/lib.rs` holds the `outbox` ([out](out.md)), `cards` ([router](router.md)), `restart_marker` ([lifecycle](lifecycle.md)), `dashboard` ([dashboard](dashboard.md)), `claude_account_*`/`claude_usage_cache`/`usage_dashboard` ([claude-accounts](claude-accounts.md)), `agy_profile` ([agy](agy.md)), `live_cards`/`live_progress_pref` ([progress](progress.md)), `pending_jobs`/`transcript` ([session](session.md)), `carryover_mute` ([dispatch](dispatch.md)) tables): `pub const MIGRATIONS: Migrations = Migrations { crate_name: "memory", steps: &["CREATE TABLE …; CREATE INDEX …;"] };`. `steps[i]` takes version i to i + 1; a step may hold several statements.
2. Append only: never edit, reorder or delete a shipped step (the stored version counts steps by index). `crate_name` is the row key: unique per DB file, never renamed.
3. Steps run inside the transaction: no `BEGIN`/`COMMIT`, no `VACUUM`, no `PRAGMA journal_mode`; `PRAGMA foreign_keys` is a no-op there (SQLite rules).
4. Pass it at open: `store::open(&paths.db, &[bot::MIGRATIONS, memory::MIGRATIONS])`; `ctx.db` takes its own list. Every opener passes every crate it reads or writes: a crate not passed is neither migrated nor checked for `TooNew`.
5. Test like `store_migrations.rs`: a fresh temp DB gets every step, reopening applies nothing.
6. Retiring a table (2026-12-10, `memory_queue`): the module owning its `SCHEMA` may be deleted, but its step stays in the list as a frozen byte-identical copy (`QUEUE_SCHEMA_RETIRED` in `crates/memory/src/store.rs`), and a new last step drops it (`DROP TABLE IF EXISTS`). Deleting the step would shift every later index and make old DBs skip or rerun steps.

## Errors (`StoreError` Display, exact)
- `Io`, `Sqlite`: `{path}: {source}`
- `NotWal`: `{path}: journal_mode is {mode}, not wal`
- `TooNew`: `{path}: {crate_name} schema version {found} is newer than this build's {known} — run a newer saengharness`
- `Migration`: `{path}: {crate_name} migration to version {version} failed: {source}`

## Tests (`store_migrations.rs`, 14 `#[test]`)
- `db_opens_migrated_and_its_conn_survives_a_poisoned_lock`, `db_wraps_a_connection_and_reports_an_open_error`: `Db` (smoke S11.245 on a real `.dev/data/bot.db`).
- Test steps have no `IF NOT EXISTS` on purpose (`store_migrations.rs:13`): a step run twice fails.
- `fresh_db_gets_every_step`, `reopening_applies_nothing`, `failing_step_rolls_back`, `newer_db_is_refused`: the migration rules above; failure: [Gotchas](#gotchas).
- `open_sets_wal_and_pragmas`: `journal_mode` = `wal`, `synchronous` = `1`, `foreign_keys` = `1`, `journal_size_limit` = `4194304`, `busy_timeout` = `5000`.
- `transaction_takes_the_write_lock_at_begin`: with `conn.transaction()` open, a second connection's `BEGIN IMMEDIATE` (busy_timeout 0) gets `DatabaseBusy`.
- `two_connections_writing_at_once_both_succeed`: two connections writing concurrently, 100 rows, 100 distinct.
  - Flaky under full-suite load (2026-10-24, `cargo xtask test --all`): panicked at `store_migrations.rs:133` (`store::open(..).unwrap()` in a writer thread); 3/3 green alone. Suspected (not confirmed): two first-time `open` calls race the migration step on a fresh file and one gets `database is locked` before `busy_timeout` applies. Next: print the error, check `open` sets `busy_timeout` before migrating.
- `write_retries_the_whole_transaction_on_busy`: the closure returns busy 517 on its first run; 2 runs, only the second run's row is stored.
- `write_stops_retrying`: busy 5 on every run fails after `WRITE_ATTEMPTS` runs; a non-busy error (`QueryReturnedNoRows`) stops after 1.
- `read_only_open_reads_but_never_writes_or_creates`: reads rows; an `INSERT` fails; a missing path errors and creates no file.

## Log lines
- INFO `store: opened` path, count (migration crates); INFO `store: opened read-only` path.
- INFO `store: migrated` path, crate_name, from, to — only when steps ran, after commit.
- WARN `store: database busy, retrying` attempt, max, error — `write` reruns and the WAL switch.

## Gotchas
- `write`'s closure is `FnMut` and may run 3 times: keep side effects (Discord messages, counters, HTTP) outside it or idempotent.
- Worst-case `write` wait ≈ 3 × 5.5 s: the busy budget is a sum of nominal sleeps (5 s gave up at 5,509.5 ms on Windows, S3). Keep write transactions well under 5 s; timing tests need margin.
- `conn.transaction()` on an opened connection is IMMEDIATE even for reads: a read-only transaction blocks writers. Read in autocommit, or with `transaction_with_behavior(TransactionBehavior::Deferred)` and no writes in it.
- Migrations commit per crate, not in one transaction as the design says ("applied at start in one transaction", [architecture](architecture.md#storage)): one IMMEDIATE transaction per crate holds its steps and its own `schema_version` row. A crate that fails (`TooNew`, `Migration { version: index + 1 }`, `Sqlite`) leaves nothing of its own: its transaction rolls back, earlier steps included, and `open` returns the error. Crates earlier in the slice stay committed, later ones are not tried: crate A migrated + crate B not is a possible end state.
- Downgrade: an older exe on a newer DB fails `TooNew` at open; no down-migrations.
- A crate with zero steps never creates `schema_version` (the equal path rolls back).
- `*.db*` is gitignored (`.gitignore:7`), `-wal`/`-shm` files included.
- Maintenance: update this page when `store.rs` changes (open pragmas, retry, migration rules), when a crate adds its `MIGRATIONS` or a new DB file, or when the S3 store rules change.
