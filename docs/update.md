# update — drain-then-swap install

Owner 2026-11-09 (gate A, approved with B: no 30-min card). `install.cmd` / `cargo xtask install`
never kills a running LLM turn: the new build is staged beside the running exe, the bot parks new
jobs, waits until idle, swaps the exe by rename and restarts itself; the successor runs the parked
jobs. Spike: [spikes](spikes.md) `#swap-a-running-exe-on-windows-2026-11-09-owner-gate-a-drain-then-swap-install`.

## Where
- Install side: `xtask/src/install.rs` (`running`, `stage`, `staged`, `clear_stage`, `--now`);
  [dev-scripts](dev-scripts.md#install).
- Bot side: `crates/bot/src/update.rs` (`staged`, `old`, `staged_at`, `swap`, `remove_old`,
  `decide`, `Queue` over table `update_queue`, notices); `Jobs::{begin_drain, draining, end_drain,
  replay, park}` in `crates/bot/src/jobs.rs`; `Bot::{start_update_loop, update_loop, update_tick}`
  (`update::Tick` = phase, failed build mtime, started total) and the swap
  in `Bot::restart_now` in `crates/bot/src/lifecycle.rs`. Schema step = last `bot::MIGRATIONS` entry.

## Flow
- Handoff = one file: `<dir>\saengharness.exe.new` present = update staged. No flag file. Install
  copies to `.new.tmp`, then renames over `.new`; repeated installs replace `.new`, the swap takes
  whatever `.new` holds then (the newest build).
- Install: a process runs exactly `<dir>\saengharness.exe` -> config steps, stage, print
  `install: update staged ...`, exit 0, no stop/copy/start. No running bot -> copy + start, a stale
  `.new` removed. `--now` = the old kill-and-copy path.
- Bot, first READY: `remove_old` (WARN `update: old exe not removed` while a process still holds
  it; retried next boot), `Jobs::replay` of `update_queue`, `Bot::announce_update` (owner
  2026-11-18: `take_notice` -> delete the draining notice, post `updated_notice(from, VERSION)`
  `✅🎉 อัปเดตสำเร็จ! ... `<VERSION>``; INFO `update: updated notice sent`; no row = plain boot,
  nothing said), then `update_loop`, tick `TICK_S` 10 s.
- Tick = `decide(phase, staged, busy, now)`; `busy` = `idle_restart::busy_reasons` (job, child,
  bg-check, outbox, edit-queue, `common::busy` holds; the `work-card` hold spans a `!work` card/batch run
  (`poll_at`, `run_approval`, `run_batch`) so the swap never cuts between backend turns: live bug
  2026-12-11 WI-403794, killed after sync-docs before the commit; `deploy_tick` does not hold it):
  - Normal + `.new` -> `Jobs::begin_drain`, INFO `update: staged; draining`, main-channel
    `draining_notice(busy, from, to)` (`t!`; owner 2026-11-18: `` `<this VERSION>` ➡️ `<staged>` ``,
    `staged_version` = `.new --version` via `Program::SelfExe`, `?` when it does not answer, WARN
    `update: staged version unreadable|not run`; INFO `update: versions`). Its message id + both
    versions go to `update_notice` (one row, `NOTICE_SCHEMA`, `Queue::save_notice`); a failed swap
    or cancelled drain clears the row.
  - Draining + busy -> wait; WARN `update: still draining` every `STILL_DRAINING_S` 30 min. No
    time limit (owner B).
  - Draining + idle -> `swap`: delete leftover `.old`, `saengharness.exe` -> `.old`, `.new` ->
    `saengharness.exe` (second rename fails -> `.old` moved back, ERROR `update: swap rename
    failed`); then `restart_now(true, dashboard, "update")`; successor = new image.
  - Swap failed -> ERROR `update: swap failed`, `end_drain` (parked jobs start on this exe),
    `failed_notice`; that same `.new` (mtime) is not retried until install stages another.
  - Draining + `.new` gone (deleted by hand) -> INFO `update: drain cancelled`, `end_drain`.
- Parking (`Jobs::start_with` -> `park`): while draining every new job but a watched one (kanban
  `start_watching` waits on its result) goes to `update_queue (channel_id, body JSON, queued_at)`
  with its follow-up `attempt`; thread gets `parked_notice`. Store failure -> ERROR `job: park
  failed; running it on this exe` and the job runs (never lost). Body with an unknown backend
  key or bad id -> WARN `update: parked job unreadable; dropped` at replay.
- Run now (owner 2026-11-13): the parked notice carries one ✅ (`update::components(row)`, custom
  id `saengharness:updaterun:<queue row id>`, `update::KIND`). The click (`Router::update_run` ->
  `JobControl::run_parked` -> `Jobs::run_parked`) takes that one row out of the queue
  (`Queue::take`) and starts it on the current exe with parking off (`start_with(.., parkable =
  false)`); the drain and the other parked jobs are untouched, so the swap still happens once
  the forced job ends. The notice is repainted `▶️ ...` without the button; a row already gone
  (replayed by the successor, pressed twice, or not draining any more) repaints `⏸️ ไม่ได้รออยู่
  ในคิวแล้ว` and runs nothing. INFO `job: parked job forced on this exe` / `job: parked run-now
  skipped` (reason), `update: run-now click` (row, ran).
- Cancel (owner 2026-11-18): the parked notice's second button ❌ (`update::drop_custom_id(row)`,
  custom id `saengharness:updatedrop:<row>`, `update::DROP_KIND`). The click (`Router::update_drop`
  -> `JobControl::drop_parked` -> `Jobs::drop_parked` = `Queue::take`) removes the row, so the job
  never runs (not here, not after the swap); the notice is deleted and the owner's message gets
  ⏳ off, ❌ on. A row already gone repaints `⏸️ ไม่ได้รออยู่ในคิวแล้ว` without buttons. INFO
  `job: parked job dropped` / `job: parked drop skipped` (reason), `update: drop click`.
- Any restart takes a staged build: `restart_now` swaps when `.new` exists (dashboard 🔁 while
  draining = swap now; idle restart too). Idle restart needs no skip: it fires only when idle, the
  same condition the swap waits for, and parked jobs are in the DB.
- Out of scope: telling a running turn to save its work (no harness steering; `claude -p`
  takes no mid-turn input); a finished turn's session is already saved.

## Gotchas
- A running exe renames but never overwrites (`os error 32`); `.old` deletes only after its
  process exits (spike). Harness children run the same image, so `busy` must include `child`.
- `Get-Process .Path` keeps the old path after a rename, so install's `running`/`stop` match still
  finds the renamed bot.
- Any smoke that runs `xtask install` or boots the real exe passes `--no-start` / keeps autostart
  off ([agent-lessons](agent-lessons.md#smokes)).

## Tests
- `bot` lib `update::tests` (decide, swap order + leftover, failed swap moves `.old` back, swap and
  cleanup errors, queue store errors + unreadable rows, body round trip, `take` by row + button id
  round trip); `crates/bot/tests/lifecycle.rs`
  `the_update_tick_drains_swaps_and_cancels` (drain + notice, park, swap, refused restart starts the
  parked job, failed swap not retried, 30-min WARN, cancel); `crates/bot/tests/jobs.rs` `a_job_started_while_draining_parks_and_replays_after_a_reopen`,
  `ending_the_drain_starts_the_parked_jobs_here`,
  `the_parked_notice_has_a_run_now_button_that_starts_that_job_on_this_exe`,
  `a_dropped_parked_job_never_runs`; lib `update::tests::versions_parse_and_the_notice_round_trips`;
  `lifecycle.rs` `the_draining_notice_names_versions_and_the_successor_replaces_it`;
  `commands.rs` `the_update_drop_click_drops_the_row_deletes_the_notice_and_marks_the_message`;
  `crates/bot/tests/commands.rs` `the_update_run_now_click_forces_the_parked_row_and_repaints_the_notice`;
  xtask `install::tests`.
- Smokes: S10.32 (install stages beside a running exe), S10.33 (swap under a running process, the
  new exe runs, `.old` deleted after exit, parked job survives a DB reopen), S10.34 (notices posted
  to the test channel and read back, versions in the draining + updated notices; the parked
  notice's ✅ and ❌ custom ids survive the round trip). Not driven live: a full bot drain + self-restart in Discord
  (would need a second real bot on the token).
