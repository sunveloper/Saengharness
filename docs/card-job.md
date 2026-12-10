# card-job (shared card-turn plumbing)

`crates/bot/src/card_job.rs` (ROADMAP §5.3). The one copy of what `!work`
([daily-work](daily-work.md)) and the kanban runner ([kanban](kanban.md)) both do to run a card
turn. Domain stores stay in their own modules (`work::Store` AzDO rows, `kanban::Kanban` cards).

## API
- `ThreadPin {backend, repo, model, effort}` + `bind(sessions, thread, &pin)`: pins backend
  (refused → WARN, old kept), pending repo, and model/effort only when `Some` (unknown effort →
  WARN), and marks the thread a card thread (`SessionStore::set_card`, `<cid>/card.txt`): its
  turns always resolve to `orchestrator::Mode::Direct` ([orchestrator](orchestrator.md)). Callers: `work::host::LiveHost::bind_thread` (backend + repo), `kanban_runner::LiveHost::bind_thread`.
- `start_watched(jobs, channel, prompt, new_thread)`: `Job::synthetic(.., TurnKind::Bot)` with
  `new_thread`, through `JobControl::start_watched`; `None` = channel 0 or runner gone (logged).
  Callers: both `LiveHost::start_job`, `scheduler::LiveHost::start`.
- `kill(procs, job)`: `kill_jobs` + `kill_process_tree` for one job id (owner-kill mark first).
  Callers: both `LiveHost::kill_job`.
- `TurnOutcome {Done(reply), Failed(result), Dropped, TimedOut}` + `await_turn(done, limit, kill)`:
  timeout runs the boxed `kill` in `spawn_blocking` (a panic there is logged, still `TimedOut`).
  Callers: `Work::turn` (job path), `kanban_runner::Runner::watch_job`.
- `open_starter_thread(out, main, starter, name)`: posts `starter` (chunked) in `main`, opens
  thread `name` on its last message. Caller: `kanban_runner::LiveHost::create_thread` (`🗂️ <name>`)
  (`Work` left it for `open_repo_thread`, ROADMAP3 M2).
- `open_repo_thread(out, channel, backend_label, path, title, ping)` (ROADMAP3 M2, 2026-11-24):
  the dashboard `My Computer` thread open, shared: ⏳ `backend_switch_embed` (`กำลังเปิด thread:
  <backend_label>`) in `channel`, awaits `ping` (a `String`, `""` = ok; the caller moves blocking
  work off the runtime), creates thread `title` on the embed, deletes the embed. Error ping /
  refused create = one ❌ line in `channel`, `None`. Callers: `explorer::open_thread` (its `Job`
  stays there), `Work::thread_of` (`[WI-<id>][<label>]`, `path` = `Work::workspace_path`).
- `LoopSwitch::{WORK, KANBAN}` `.get(conn)` / `.set(conn, on)`: table `loop_switch(name, enabled)`.
  `work::Store::{poll_enabled, set_poll_enabled}` and `kanban::Kanban::{loop_enabled, set_loop_enabled}` read it.

## Migration
- `SWITCH_SCHEMA` = last step of `bot::MIGRATIONS`: creates `loop_switch`, copies
  `work_state.poll_enabled` (id 1) → `work`, `kanban_state.loop_enabled` (`'0'` → 0, else 1) →
  `kanban`. No old row → no new row (work falls back to `AZDO_AUTOSTART`, kanban reads on).
- Old rows stay in place, unread (no `DROP`, so a downgrade still reads its last value; a
  switch flipped after the upgrade is not seen by an older exe).

## Log lines (`card-job:` prefix)
`job queued` / `job not started`, `job kill` (`killed`, `pid_missing`), `turn timed out`
(`next=kill`), `turn ended without a result`, `thread opened` / `thread not opened` /
`starter not sent`, `loop switch saved`, `backend not pinned`, `effort not accepted`.

## Not moved (yet)
- `work::run_loop` / `kanban_runner::run_loop`, `recover` / `block_orphans`, diff stat
  (`work/git.rs::diff_report` vs `kanban_runner::diff_stat`), `!work`/`!kanban` command arms:
  loop shapes, recovery rules and diff outputs differ per domain; merging them changes behaviour.

## Owner ping
- A job ending in a card thread (`sessions.is_card`, set by `bind`) sends no lone `<@owner>` ping (owner 2026-12-10); other threads keep it ([out](out.md)). `jobs.rs` logs INFO `job: owner ping skipped` `reason="card thread"`.

## Tests
- `jobs::no_owner_ping_in_a_card_thread`, `jobs::a_normal_thread_still_gets_the_owner_ping`.
- `crates/bot/tests/card_job.rs`: `await_turn` done / failed / dropped / timeout kills once /
  panicking kill; `loop_switch` rows; migration carries both old `off` values; fresh db no row.
- Callers stay pinned by `daily_work::`, `kanban_runner::`, `kanban_host::`, `work_host::`.
- Smokes S8.37 (`smoke_work::work_card_runs_through_card_job_on_the_live_host`), S8.38 (S11.76
  rerun + `!kanban off/on`) in [smoke-checks](smoke-checks.md).
