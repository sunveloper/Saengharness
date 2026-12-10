# Memory feed (M4.9)

Every finished bot turn records an experience row and queues the memory worker's observer
calls in SQLite; workers turn them into observations / summaries.

## Where
- `crates/memory/src/queue.rs`: `Queue`, `SCHEMA` (table `memory_queue`), `TurnFeed`, `Kind`,
  `Job`, `Step`, `WorkerConfig`, consts `CONCURRENCY`=2, `RETRIES`=2, `PROMPT_MAX_CHARS`=4000,
  `MESSAGE_MAX_CHARS`=12000.
- `crates/memory/src/obs.rs`: `record_turn(conn, &TurnRecord)` (W2 of [obs-marker](designs/obs-marker.md)), `Obs`, `take_obs`;
  `experience::trace::touched_paths`.
- `crates/bot/src/memory_feed.rs`: `Feed` (`open`, `after_turn`, `end_channel`, `queue`,
  `traces_dir`), `FinishedTurn`, `TraceCapture` (`RunHooks`), `loops`.
- Tests: `crates/memory/tests/queue.rs` (restart, retry, order, skip, session end, no
  duplicate after a mid-way failure, atomic enqueue, panic -> retry, runtime not blocked),
  `crates/bot/tests/memory_feed.rs`, `crates/bot/tests/jobs.rs`
  (`a_finished_job_records_experience_and_queues_the_observer`,
  `clear_ends_the_channel_memory_session`).

## Flow
1. `Backends::spawn_watched` composes `TraceCapture` with the pid marker + watchdog;
   `before_cleanup` runs `experience::trace::capture_job_trace` into
   `<data_dir>/traces/job_<id>.jsonl`. No job id (ping, priming) = no trace.
2. `Jobs::run_job` builds a `post_turn::Settle` closure (repo + `ThreadState` loaded eagerly):
   `RunBackend::feed()` -> `Feed::after_turn` in `spawn_blocking`, done AND error turns. It runs
   at once with `verified: None` (error turn, no repo/baseline, closed thread), else when the
   post-turn check settles with the verify verdict.
   - `experience::record_experience` (status `done`/`error`, repo = pending repo path, `verified`).
   - `continuity::record_turn` with the same verdict ([continuity](continuity.md#job-end-m613)).
   - `obs::record_turn` (replaces `Queue::enqueue_turn`; the queue and observer code stay until W3):
     session `memory_session_id(channel, project_of(repo))`, user prompt row (prompt_number
     continues per session), session set `active`, one `tool_uses` row per trace call
     (`last_tool_calls(traces, job, 40)`, no observation link). Valid `SAENGHARNESS_OBS` marker
     (`FinishedTurn.obs`, stripped from the reply by `jobs.rs` before the post) = one observation
     + one `summaries` row; Missing/Invalid marker with >= 1 tool call = one raw record
     (type `change`, title = first prompt line, narrative = prompt + `Tools: name xN` + final
     answer cut to `[memory] turn_text_chars` + outcome); chat-only turn without marker = nothing.
     Paths via `touched_paths`. One transaction: a failure leaves nothing and logs ERROR
     `op=memory.obs.record job= session= err=` (no retry; INFO `op=memory.obs marker=valid|invalid|missing|skipped reason= job= session= obs_id=`).
3. Session end (`Feed::end_channel` marks every active session of the channel `completed` directly, prefix
   `saengharness-<channel>-`): claude rollover (`ClaudeEnv::end_memory_session` ->
   `Backends::end_memory_session`, reason `rollover`), `!clear` (`Jobs::clear_reset`, reason
   `clear`), idle-thread delete (`Bot::clean_idle_threads` -> `Jobs::end_memory_session`,
   reason `thread deleted`). The next turn reopens it.

## Queue table `memory_queue`
- Columns: `id`, `kind` (`observe`|`summarize`|`end`), `session`, `project`, `payload` (JSON),
  `status` (`pending`|`running`|`failed`), `attempts`, `last_error`, `created_at_epoch`,
  `updated_at_epoch`; index `(status, session, id)`.
- `claim`: oldest pending row whose session has no running row and no older pending row
  (per-session order; 2 workers run 2 sessions at once).
- Done = row deleted. Error = `attempts+1`, back to `pending`; `attempts >= RETRIES` = `failed`
  (kept 7 days, then dropped at `Queue::open`). A failed row never blocks later rows.
- `Queue::open`: `ensure_segmenter_version`, `running` -> `pending` (restart resumes), old
  failed rows dropped.
- Runtime shutdown cancels a `Queue::db` blocking task: it logs `memory-feed: DB task cancelled` (info)
  and never resolves (no panic); the row stays `running` until the next open.
- Observe: `insert_observation_in` per parsed observation (dedupe on title+narrative hash),
  then `insert_tool_use_in` linked to the first id. `SkippedTool` / `Dropped` = done, nothing
  stored.
- Every store (observe, summarize, end) commits in ONE transaction with the row's `DELETE`: a
  failure mid-way rolls back all of it, a retry never stores twice.
- `run_one`: every DB call goes through `Queue::db` (`spawn_blocking`, lock taken inside the
  blocking task, never held across `.await`). `process` runs under `catch_unwind`: a panic =
  ERROR `memory-feed: row panicked`, then handled like an error (`last_error` = `panic: <msg>`,
  retry/failed). `Queue::with` / `enqueue_*` / `claim` stay sync: call them off the async
  threads (`after_turn` runs in `spawn_blocking`).

## Loops (`memory_feed::loops`, pushed into `Wiring.loops` by `lifecycle::wiring::open_feed`)
- `CONCURRENCY` workers `Queue::worker` (idle poll 5 s, 30 s pause after a failed row); only
  when `observer::build_links` succeeded (work dir `<data_dir>/observer`).
- Maintenance: `prune_traces(traces, STORAGE_TRACES_KEEP_DAYS)` at boot and each tick; every
  `SAENGHARNESS_CONSOLIDATE_INTERVAL_S` (default 21600) `experience::consolidate::consolidate`.

## Settings
`[memory] turn_text_chars` (1500, clamp 100..=20000; `keys::MEMORY_TURN_TEXT_CHARS`). Read: `SAENGHARNESS_CONSOLIDATE_INTERVAL_S`, `SAENGHARNESS_CONSOLIDATE_STEPS`,
`STORAGE_TRACES_KEEP_DAYS`, `EXPERIENCE_MAX_BYTES`/entries, observer chain settings.

## Logs
`memory-feed: queue opened|turn queued|session end queued|session completed|row failed|
row panicked|
experience skipped|turn not queued|session end not queued|trace not captured|turn hook failed|
maintenance loop started|traces pruned|consolidate failed|off|workers off`; plus
`experience: trace written`.

## Gotchas
- Production opens with `memory::MIGRATIONS`; until it lists `memory::queue::SCHEMA` the feed
  logs `memory-feed: off` (no such table) and turns run without it. Tests use a local
  `Migrations` with the queue step.
- The trace file is overwritten per spawn: a job with several CLI spawns keeps the last one.
- `prior_context` is empty (stateless links); summaries run per turn, session end only marks
  `completed`.
- Experience `user` is `None` (`MessageRef` carries no author).
