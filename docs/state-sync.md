# State sync
- Where: `crates/bot/src/state_sync.rs` (`Settings`, `export_db`, `scrub_value`, `https_form`, `remote_is_public`, `StateSync::sync_once`, `run_loop`, `diverged_text`); loop started by `Bot::start_state_sync` in `crates/bot/src/lifecycle.rs` (first READY, next to the gate reminder). Git runs through `verify_gate::run_captured` (Job Object, timeout, extra env). State = one SQLite file; no file-tree copy.
- Settings: [config](config.md#bot-settings-botlifecyclebootsettingsfrom_settings) `SAENGHARNESS_SYNC_REPO` (`""` = off; `""` during coexistence), `SAENGHARNESS_SYNC_INTERVAL_S` 1800 (300..=604800), `SAENGHARNESS_SYNC_GIT_SSH_KEY`.
- Setup (owner): a git working tree with `origin` = a private repo, branch checked out, `user.name`/`user.email` set. Never inside the data dir or the exe dir.

## Export (`export_db(db, repo)`)
- `VACUUM INTO` a temp file in `%TEMP%` (`saengharness-sync-<pid>-<nanos>-<seq>.db` from `snapshot_path`, deleted after; the per-process `seq` keeps two exports within the clock's resolution apart, which collided as `table schema_version already exists` before 2026-11-24), read from that snapshot only: the live db is never locked for the read.
- One `tables/<table>.jsonl` per `pragma_table_list` `type = 'table'`; skipped: virtual/FTS5, shadow, `sqlite_*`, `loop_runs` (the tick's own row would commit every run). File of a dropped table removed.
- Rows `ORDER BY` the PK columns in key order, else `rowid`; one JSON object per line, columns in table order. Blob = `{"$base64": "..."}`; NaN real = null.
- Every text cell: `common::redact::global().redact` (known secret values + secret-shape patterns, [logging](logging.md)) then emails = `[redacted:email]` (`git@host` kept). `Export.redacted` = cells changed.

## Tick (`sync_once`, blocking; `run_loop` runs it in `spawn_blocking` when `loop_runs` row `state_sync` is due)
1. Guards, failure = `Disabled(reason)`, sticky until restart, loop ends: repo not a directory; no `.git` ("not a git working tree"); repo overlaps a guard dir ("overlaps"); no `origin`; `origin` publicly readable (smart-HTTP probe `<https form>/info/refs?service=git-upload-pack`, 15 s: 200 = public, 401/403/404 = private, else unknown = WARN + continue; known verdicts cached per URL).
2. Overlapping tick = `Busy`. A tick holds `common::busy::hold("sync")` ([idle-restart](idle-restart.md) never restarts mid-sync).
3. `git fetch --quiet origin` (180 s; failure = WARN, last known tip used). Env: `GIT_TERMINAL_PROMPT=0`, `GIT_SSH_COMMAND` when an SSH key is set.
4. Read-only toward the remote: `origin/<branch>` exists and is not an ancestor of HEAD = `Diverged`; nothing exported or committed. Notice (Thai, `diverged_text`) only when `loop_runs` has no row `state_sync:diverged:<tip>` (then written): once per remote tip, across restarts. Owner fixes the repo by hand; next tick resumes.
5. Export, `git add -A -- tables`, commit `chore(state): sync <UTC>` when staged. Nothing staged and HEAD = origin tip = `NoChange`.
6. `git push --quiet origin HEAD` (never `--force`): ok = `Pushed`; rejected/timeout = `CommitOnly` (pushed next tick, or reported as diverged).

## Tests
- `crates/bot/tests/state_sync.rs` (18; real git on a temp bare origin); smoke S8.12 `tests/smoke_state_sync.rs`.

## Log lines
- INFO `state_sync: off` (boot, no repo); `state_sync: loop started` (repo, interval_s); `state_sync: exported` (tables, rows, redacted); `state_sync: pushed` (commit, rows); `state_sync: no change`; `state_sync: dropped table file removed` (file).
- WARN `state_sync: remote diverged; nothing pushed` (tip, notify = first time); `state_sync: push failed; committed locally, retry next tick` (commit); `state_sync: push rejected` (error, redacted); `state_sync: fetch failed; using the last known origin tip`; `state_sync: fetch timed out; ...`; `state_sync: remote visibility unknown; continuing` (url); `state_sync: previous run still active; skipped`; `lifecycle: main message skipped` (no main channel) / `lifecycle: main message not sent` (what `state_sync`).
- ERROR `state_sync: disabled` (repo, reason; once, then silent); `state_sync: failed` (error: export / commit / detached HEAD); `state_sync: loop not started` (store).
