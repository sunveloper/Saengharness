# Memory feed (M4.9)

Every finished bot turn records an experience row, its continuity mirror and the turn's memory
rows straight into SQLite (`memory::obs::record_turn`). No observer LLM, no queue
([obs-marker](designs/obs-marker.md)).

## Where
- `crates/memory/src/obs.rs`: `record_turn(conn, &TurnRecord)`, `Obs`, `take_obs`;
  `experience::trace::touched_paths`.
- `crates/bot/src/memory_feed.rs`: `Feed` (`open`, `with`, `after_turn`, `end_channel`,
  `traces_dir`; `queue()` is a transitional shim returning `&Feed`), `FinishedTurn`,
  `TraceCapture` (`RunHooks`), `loops`. `Feed` holds a plain `common::store::Db`.
- Tests: `crates/bot/tests/memory_feed.rs`, `crates/bot/tests/jobs.rs`
  (`a_finished_job_records_experience_and_stores_its_turn_without_a_queue_row`,
  `clear_ends_the_channel_memory_session`), `crates/memory/tests/obs.rs`,
  `crates/memory/tests/migrations.rs` (`memory_queue` absent).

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
   - Filtered before `obs::record_turn` (`Feed::after_turn`): calls of a `[memory] skip_tools`
     tool, of a memory-retrieval tool (`mem_search`, `outline`, `unfold`, any MCP prefix) or of a
     shell command matching `[memory] skip_bash_patterns` (segment-aware) are dropped (feature
     usage still counts them); a repo matching `[memory] exclude_projects` skips `record_turn`
     (INFO `op=memory.exclude project= job=`). Inside `record_turn`: a prompt that is empty after
     `strip_tags` (private-only) stores nothing, INFO `marker=skipped reason=private`.
   - `obs::record_turn`: session `memory_session_id(channel, project_of(repo))`, user prompt row
     (prompt_number continues per session), session set `active`, one `tool_uses` row per trace
     call (`last_tool_calls(traces, job, 40)`, no observation link). Valid `SAENGHARNESS_OBS`
     marker (`FinishedTurn.obs`, stripped from the reply by `jobs.rs` before the post) = one
     observation + one `summaries` row; Missing/Invalid marker with >= 1 tool call = one raw
     record (type `change`, title = first prompt line, narrative = prompt + `Tools: name xN` +
     final answer cut to `[memory] turn_text_chars` + outcome); chat-only turn without marker =
     nothing. Paths via `touched_paths` (skips a call whose result carrier has `is_error`/`isError` true or `status` failed/error; no result = kept; a non-zero command exit is not a tool failure). Titles: whitespace runs collapse to one space, cut on graphemes. `tool_text` elides `data:*;base64,` URLs and base64 runs > 1,024 chars to `<elided N bytes>`; `tool_uses.tool_response` and the raw record result keep 60% head + `[... N chars ...]` + 30% tail. One transaction: a failure leaves nothing and logs ERROR
     `op=memory.obs.record job= backend= model= session= err=` (no retry; INFO
     `op=memory.obs marker=valid|invalid|missing|skipped reason= job= backend= model= session= obs_id=`;
     empty backend/model log `-`).
3. Session end (`Feed::end_channel` marks every active session of the channel `completed` directly, prefix
   `saengharness-<channel>-`): claude rollover (`ClaudeEnv::end_memory_session` ->
   `Backends::end_memory_session`, reason `rollover`), `!clear` (`Jobs::clear_reset`, reason
   `clear`), idle-thread delete (`Bot::clean_idle_threads` -> `Jobs::end_memory_session`,
   reason `thread deleted`). The next turn reopens it.

## Removed queue
The `memory_queue` table was dropped by the last `memory::MIGRATIONS` step (`DROP TABLE IF EXISTS`);
pending rows had no worker left. Step 5 keeps the frozen create statement (`QUEUE_SCHEMA_RETIRED`
in `crates/memory/src/store.rs`) so the version chain stays valid.

## Loops (`memory_feed::loops`, pushed into `Wiring.loops` by `lifecycle::wiring::open_feed`)
- Maintenance: `prune_traces(traces, STORAGE_TRACES_KEEP_DAYS)` at boot and each tick; every
  `SAENGHARNESS_CONSOLIDATE_INTERVAL_S` (default 21600) `experience::consolidate::consolidate`, then `memory::maint::run_maintenance` (own blocking task, `common::busy::hold("memory-maint")`): bounded FTS5 `merge` on the 6 memory FTS tables and `DELETE FROM tool_uses` older than `[memory] tool_uses_keep_days` (30; 0 = keep). One INFO `op=memory.maint fts_merged=<n> tool_uses_deleted=<n>`; a failure logs ERROR `op=memory.maint` and the loop continues.

## Settings
`[memory] turn_text_chars` (1500, clamp 100..=20000; `keys::MEMORY_TURN_TEXT_CHARS`). Read: `SAENGHARNESS_CONSOLIDATE_INTERVAL_S`, `SAENGHARNESS_CONSOLIDATE_STEPS`,
`STORAGE_TRACES_KEEP_DAYS`, `EXPERIENCE_MAX_BYTES`/entries. `[memory] llm_timeout_ms` and
`observer_max_output_tokens` are retired (`legacy::RETIRED_MEMORY`).

## Logs
`memory-feed: session completed|session end failed|experience skipped|trace not captured|
maintenance loop started|traces pruned|consolidate failed|off`; plus `experience: trace written`.

## Dedup (P8)
- `obs::record_turn` with a valid marker first calls `dedup::merge_in`: same project + `title_key` + identifier-token guard (`exact_title_match`) = no new row; `occurrence_count += 1`, facts and files unioned (caps 5 facts / 20 files), `seg` refreshed, reinforcement appended; INFO `op=memory.obs marker=valid dedup=merged obs_id=`. The summary row is still written. Raw records never merge.
- `Feed::open` runs `dedup::backfill_title_keys` after the segmenter stamp: one transaction, stamp `memory_meta.title_key_version`; above 50,000 rows WARN `op=memory.dedup.backfill skipped rows=`; failure logs ERROR `op=memory.dedup.backfill` and open continues.

## Doctor (P13)
- `Feed::open` runs `memory::doctor::repair_fts` after the title-key backfill: missing FTS sync trigger or FTS/content count gap = trigger re-create + FTS `rebuild`; INFO `op=memory.fts.repair table= reason=`; failure logs ERROR `op=memory.fts.repair` and open continues ([memory-store](memory-store.md#doctor-and-fts-repair)).
- `obs::record_turn` bumps `obs_outcomes` (day x backend x model x marker outcome) in its transaction; `!memory doctor` shows the 30-day rate.

## Gotchas
- `Feed::open` stamps the segmenter version (`search::ensure_segmenter_version`); a DB that cannot
  open logs `memory-feed: off` and turns run without it.
- The trace file is overwritten per spawn: a job with several CLI spawns keeps the last one.
- Experience `user` is `None` (`MessageRef` carries no author).
