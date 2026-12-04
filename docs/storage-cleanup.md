# Storage cleanup
- Where: `crates/bot/src/storage_cleanup.rs` (`Plan`, `prune_storage`, `Stats`); called by `Bot::prune_storage` in `crates/bot/src/lifecycle.rs` right after `clean_idle_threads` (boot + every 24 h, [lifecycle](lifecycle.md#idle-thread-delete-clean_idle_threads-idle_threads)), in `spawn_blocking`.
- Scope: own channel only (`DISCORD_CHANNEL_ID`); the thread list includes archived public + private threads (`Out::threads`).

## One pass (`prune_storage(conn, keep, plan, now)`)
- Sessions: `<data>/sessions/<digits>` dir not in `keep` whose newest mtime (dir or a direct child) is older than `THREAD_IDLE_DELETE_DAYS` (3) = removed. `keep` = listed threads not just deleted + main channel + channels with a running job. Non-digit names skipped.
- Traces: `trace::prune_traces(<data>/traces, STORAGE_TRACES_KEEP_DAYS 14)`.
- Crash leftovers of the deleted `!lead` lane worktrees (D4, docs/designs/remove-lead.md): `<data>/lead-wt/*` dirs idle longer than the thread days, swept through a private literal const in `storage_cleanup.rs`; nothing else names the feature.
- Eval runs: `prompt_eval::prune_runs_in(conn, <data>/eval-runs, STORAGE_EVAL_RUNS_KEEP_DAYS 14)`: old dirs removed, their `eval_runs` rows deleted.
- Missing roots = 0. Data dir = the bot db's parent.

## Tests
- `crates/bot/tests/storage_cleanup.rs` (3); smoke S8.9 `tests/smoke_storage_cleanup.rs`.

## Log lines
- INFO `storage-cleanup: pruned` (sessions, traces, eval_runs, lane_worktrees).
- WARN `storage-cleanup: session dir delete failed` (dir, error); `storage-cleanup: skipped` (reason `no data dir`).
- ERROR `storage-cleanup: store unreadable` (error); `storage-cleanup: task failed` (error).
