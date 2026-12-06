# Lounge API + scheduler

AI Lounge + scheduled tasks. Code:
`crates/bot/src/{lounge,scheduler}.rs`; wiring `lifecycle/wiring.rs` (search `docs/lounge.md`).

## Where it runs
- Same socket as [memory-api](memory-api.md) + [kanban](kanban.md): `memory_api::start_with(.., |port|
  kanban_api::routes(..).merge(lounge::routes(..)))`, port `SAENGHARNESS_LOUNGE_PORT` (8766 during
  coexistence). Busy set port = boot stops (`BootError::Port`), no fallback.
- Store: `Lounge::open(<data>/bot.db)`; open failure = WARN `lounge: disabled`, routes, loop and
  agy context all off. Migration `lounge::SCHEMA` in `bot::MIGRATIONS`.
- Tables: `lounge_entries(id, ts, agent, msg, channel_id)` keeps the newest `MAX_ENTRIES` 50 (older
  rows deleted on post); `scheduled_tasks(id, channel_id, prompt, interval_seconds, next_run_at,
  created_at, once, state)`. Closed task = row deleted (JSON still reports `active: 1`). `once = 1`
  = a harness [schedule_wakeup](harness.md#schedule_wakeup) row: `state` 0 asked (waits for the
  owner's ✅ card) / 1 armed / 2 rejected / 3 cancelled / 4 expired (`lounge::WAKE_*`; added by
  migration `state INTEGER NOT NULL DEFAULT 1`, so old rows stay armed). Only armed rows fire, then
  are deleted; a due asked row expires. 2-4 stay as notes until the thread's next owner message
  takes them (`Lounge::take_wakeup_notes`). `/api/tasks` rows are `once = 0`, `state = 1`.

## Routes (`lounge::routes`)
- Guard = `kanban_api::local_check` (shared): Host/Origin loopback `127.0.0.1|localhost:<port>`
  (LAN peer: also an IP literal, [web-routes](web-routes.md#lan)) else 403; `SAENGHARNESS_API_SECRET` set = `X-Api-Secret` or `Authorization: Bearer` required, else
  401 `{"error":"unauthorized"}`; non-GET without `Content-Type: application/json` = 415.
- GET `/api/lounge` -> newest 50, oldest first; each `{ts, agent, msg, message, channel_id}`.
- POST `/api/lounge` `{agent|label, msg|message, channel_id?}` -> 201 entry. Agent default `agy`.
  400: `invalid JSON body`, `body must be a JSON object`, `msg field is required`,
  `channel_id must be an integer`. Falsy values read as empty.
- GET `/api/tasks` -> all tasks by id. POST `/api/tasks` `{channel_id, prompt, interval_seconds}`
  -> 201 task, first run `now + interval`. 400: `channel_id must be a non-negative integer`,
  `prompt is required`, `interval_seconds must be an integer >= 60`.
- DELETE `/api/tasks/{id}` -> `{"status":"deactivated"}` (row deleted); 404 `task not found`;
  400 `task_id must be an integer`. Without `content-type: application/json` the request gets
  415 and the task stays live (seen 2026-12-06: an interval-60 task kept firing).
- Driving one agent turn from a script: POST a task with `interval_seconds` 60, then DELETE it
  (with the content-type header) right after the first `scheduler: task fired` log line.
- `/api/codegraph` dropped (404).

## Scheduler (`scheduler.rs`)
- `run_loop` waits for `scheduler_host` (set in the commands closure: `LiveHost{out, jobs}`), then
  ticks every `TICK` 30 s; `run_due(store, host, now)` per tick.
- Per due task (id order): `Host::state(channel)`:
  - `Gone` (or channel id <= 0): task deleted.
  - else rescheduled to `next_run(next_run_at, interval, now)` = first grid slot after `now`
    (no drift, missed runs skipped, never a burst). Reschedule failure = no fire.
  - `Closed` (archived): run skipped, task kept.
  - `None` (lookup failed): fires anyway.
- Fire = `JobControl::start_watched(Job{channel, prompt, new_thread: false, ..})`. A busy thread
  queues FIFO behind the running job (per-channel job lock).
- Goal-loop retries (owner 2026-11-14, [goal](goal.md#loop-antigravity-goal-port-owner-2026-10-28)):
  `Lounge::create_retry` = a one-shot row born `WAKE_ARMED` (no confirm card), prompt
  `goal::GOAL_LOOP_PROMPT`; `Lounge::delete_once(channel, prompt)` drops it (`!goal stop`/`clear`,
  a chained loop turn). `!wakeup` lists it like any live wakeup.

## agy + MCP
- Deps `lounge_url` = `<endpoint>/api/lounge` ("" when no web API): agy gets env
  `SAENGHARNESS_LOUNGE_URL` (`agy::extra_env`), the claude MCP child gets it via `claude_env`.
- agy prompt opens with the last `agy::LOUNGE_CONTEXT_LIMIT` 10 entries (`Backends::with_lounge`,
  `lounge_context`); pings get none.

## Logs
- INFO `lounge: posted` (agent, chars) | `scheduler: task created` (task, channel, interval) |
  `scheduler: task closed` (reason `api` or `thread gone`) | `scheduler: task fired` (task,
  channel, next_run_at) | `scheduler: loop on` (tick_s).
- WARN `lounge-api: rejected` (path, reason `host or origin|secret|content-type`) |
  `lounge: disabled` | `lounge: read failed` (agy context skipped) | `scheduler: thread archived`
  (skipped) | `scheduler: thread lookup failed` (fired) | `scheduler: job not started`.
- ERROR `lounge-api: store failed` (500) | `scheduler: tick failed|reschedule failed|close failed`
  | `memory-api: bind failed` (boot stops).

## Tests
- `crates/bot/tests/lounge.rs` (routes, guard, scheduler with a fake host),
  `backends.rs::agy_stdin_opens_with_the_recent_lounge_entries`,
  `memory_api.rs` (busy port = Err).
- Smokes S8.10 / S8.11: `tests/smoke_lounge.rs` ([smoke-checks](smoke-checks.md)).
