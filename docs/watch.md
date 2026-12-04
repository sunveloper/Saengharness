# watch

Progress watchdog, loop detector, job stage tracker (M3.3).

## Files
- `crates/bot/src/watch.rs`: `Condition`, `Limits`, `Trip`, `LoopInfo`, `Snapshot`, `Watch`,
  `Snapshots`, `dur`, `warning_line`, `trip_notice`, `trip_reason`, keys `KEY_*`.
- `crates/bot/src/watch/hooks.rs`: `WatchHooks` (the runner hook), `epoch_now`.
- `crates/bot/src/watch/follow.rs`: `FileFollower`, `Recovery`, `READ_MAX_BYTES` 8 MB,
  `RECOVERY_POLL` 5 s.
- `crates/bot/src/repetition.rs`: `find_loop`, `tool_signature`, `Finding`, `LoopKind`,
  `tail_chars`.
- `crates/bot/src/job_phase.rs`: `JobPhases`, `PhaseGuard`, `Phase`, `SLOW_STAGE_S` 10,
  `SILENT_S` 120.

## Watch (`watch.rs`)
- Pure: caller passes `now` (epoch seconds). `Watch::new(limits, started)`, `feed(chunk, now)`
  (any split; partial last line kept; `\r` dropped), `check(now) -> Option<Trip>`,
  `snapshot(now)`.
- Stream shapes per line: claude stream-json (`type` system/assistant/user/result), agy
  (`event`), harness JSON (any other `type`), else plain text = answer.
- Progress (resets the clock): new thinking, new answer text, a tool call, a tool result.
  Not progress: retry noise, heartbeats, init events.
- Conditions in order: `max_total` > `repeat_answer` > `repeat_think` > `tool` (a call without
  result) > `silent`. First reached limit wins.
- A loop trips only if its stream (answer size, thinking size or tool-call count) still grew
  after the loop was first seen (the mark). `Limits.repeat` false = no loop trips.
- `max_total_s` 0 = no cap. Long turn (`TurnKind::long`: `Browser` or `GoalLoop`, ROADMAP §5.2
  2026-11-23; was a prompt-text match): `Limits::long()` swaps in `long_total_s`
  (`watch_long_max_hours` 336 = 2 weeks, owner 2026-10-29); `Backends::spawn_watched` reads the
  job's `pending_jobs.kind` (`Pending::kind(job_id)`; a side turn has no row = normal caps), boot
  recovery reads `Marker.kind`. Silent/tool limits stay the normal ones. Tests:
  `watch::browser_and_goal_turns_get_the_long_total_cap`; smoke S5.46. The limits come from
  `Backends::watch_limits(job_id, started)`; a `GoalLoop` turn's long cap is cut to the time
  left until its loop deadline (floor 60 s, owner 2026-11-24,
  [goal](goal.md#turn-deadline-cap-owner-2026-11-24)); smoke S6.34.
- Sub-agent heartbeat: on a harness run (`Program::SelfExe`) `WatchHooks::with_heartbeat_dir(<cwd>/agents)`
  scans `agents/<name>/events.jsonl` each poll; a change in total size or newest mtime =
  `Watch::heartbeat` (progress), so a parent waiting on a quiet `agent` call is not cut by the
  silent/tool trip. First poll only records. Test: `watch::a_growing_sub_agent_events_file_is_progress`.
- Claude background tasks (`system`/`background_tasks_changed`, `tasks` array length): a change
  is progress; while > 0 the `tool` and `silent` trips hold (a sub agent or
  `run_in_background` shell may work quietly for hours); `max_total` and loop trips still
  apply. Test: `watch::a_running_background_task_holds_silent_and_tool_trips_not_the_total_cap`.
- `Snapshots`: per-job board (Mutex HashMap); `publish` ignores an empty id. Card reads
  `warning_line(snap, now)`; status line reads `JobPhases::status_line(.., Some(&snap))`.
- Texts: `trip_notice` = Thai channel notice (normal message, never ephemeral); `trip_reason` =
  English log line / self-repair packet, ends `— killed by the progress watchdog`.

## Runner hook (`watch/hooks.rs`)
- `WatchHooks::new(limits, backend_label, job_id: Option<&str>, Arc<Snapshots>, epoch_now())`;
  build right before `run_cli`, one per CLI call. `Limits::from_settings` per run.
- `on_poll`: `feed(tick.chunk)`, `check`, publish snapshot (job id only), trip =
  `Verdict::Kill(trip_reason)`; the runner logs `"{name} (job {id}) killed: {reason}"`, tree-kills,
  returns `RunEnd::Killed` with stdout kept ([runner](runner.md)).
- `trip()` holds the trip after the run: caller posts `trip_notice`, delivers the reply the
  backend's parser finds in the kept stdout (claude: `claude::stream::stream_json_text`), feeds self-repair (`take_trip` returns `self_repair::Tripped`; [self-repair](self-repair.md)).
- `before_cleanup`: unpublish. Last snapshot stays visible until then.
- `poll(chunk, now)` = same logic with an injected clock (tests).

## Recovery (`watch/follow.rs`)
- After a bot restart, per still-running child: `Recovery::new(limits, started_at, output_file,
  now)`, `poll(now)` every `RECOVERY_POLL` while the pid lives. First feed stamped with the file
  mtime, later feeds with `now`. Trip: kill, log `{trip_reason} (recovered job {id})`.
- `FileFollower`: incremental read, UTF-8 decode keeps an incomplete tail, bad bytes replaced,
  at most `READ_MAX_BYTES` per read.

## Loop detector (`repetition.rs`)
- tool: same `tool_signature` 6 times in a row (volatile keys `id`, `uuid`, `timestamp`,
  `session_id`, `tool_use_id`, `call_id`, `request_id` dropped at any depth; JSON with sorted
  keys, non-ASCII kept). Each call carries its epoch seconds
  (`watch::tool_start`): the run breaks where two adjacent identical calls are >=
  `TOOL_WAIT_GAP_SECS` 60 s apart — identical calls spaced >= 60 s reset the run (blocking
  `task_output` waits are healthy; owner 2026-11-22 P11).
- line: a line >= 40 chars seen >= 8 times and >= 60 % of the last 40 non-blank lines.
- period: text ends in one block of 20..=2000 chars repeated >= 4 times; skipped when the block
  has < 5 distinct symbols or is multi-line with < 3 distinct lines (spinners, bars).
- Gotchas: lengths count chars, not bytes; digits are not normalized ("17/200" != "18/200").

## Job stages (`job_phase.rs`)
- `JobPhases` one per process; `with_clock` for tests. `phase(job, label)` guard restores the
  outer stage on drop, logs >= 1 s info, >= 10 s warn. `backend_started` / `backend_finished`
  per CLI call (the stdout file is gone after exit, mtime cannot tell answered from not started).
- `status_line(job, output_file, snap)`: up to two lines; running backend with a snapshot:
  🟠 no progress >= 120 s, 🟡 no output yet, 🟢 recent progress.
  Format: `🤖 System: <label>` (no timer; the card title has the clock). Thai UI (owner
  2026-11-03): `🤖 ระบบ: ` + `stage_text(label)`: `WAITING_PHASE` = `รอ backend`, `Preparing prompt[: x]` =
  `เตรียม prompt[: x]` (known `x` translated), `Sending result` = `กำลังส่งผลลัพธ์`; unknown labels pass
  through. Labels stay English in logs. Test `job_phase::the_thai_ui_translates_known_stages_and_keeps_unknown_ones`. Every moment in the
  `Status` field is a bare `live_progress::span`, never a wall clock (owner 2026-10-24):
  `Running 5m0s · In progress 10s`, `Silent 2m30s`, `Last output 5s`, `No output yet`,
  `Done 2m17s · busy 4m10s · 1 call`, `call 2 error 30s`; `stops at` keeps `watch::dur`.
  Every card word is English (owner 2026-10-25). Smoke S8.18.

## Settings
- `[saengharness] watch_silent_min` 60, `watch_tool_min` 120, `watch_repeat_answer_min` 5,
  `watch_repeat_think_min` 10, `watch_max_hours` 24, `watch_long_max_hours` 336 (long turns),
  `stall_detect` on (raised 2026-10-29 from 30/60/12 h, owner gate A): [config](config.md#bot-settings-botlifecyclebootsettingsfrom_settings).

## Not wired yet
- Backends (M3.4 claude, M3.6 agy, M3.10 run_backend) must build `WatchHooks` and post the
  notice / partial; card warning (M3.7) reads `Snapshots`; recovery loop at boot.

## Tests
- `crates/bot/tests/watch.rs` (42): progress watch except the card test (M3.7), plus
  `WatchHooks` publish/kill/unpublish.
- `crates/bot/tests/repetition.rs` (14): detectors; Windows-only real child
  loop killed through `run_cli` + `WatchHooks`, output kept. Self-repair card: [self-repair](self-repair.md).
- `crates/bot/tests/job_phase.rs` (15): job phase minus card, logging and
  `run_backend` tests (M3.7, M3.10).
- `crates/bot/tests/watch_recover.rs` (3): the recovery cases; parser fallbacks belong to M3.4 / M3.6.
- Lib units: `repetition` (`tail_chars`, `splitlines`), `follow` (`decode`).

## Log lines
`watch/hooks.rs`, `watch/follow.rs`, `job_phase.rs`. `watch.rs` / `repetition.rs` are pure: no lines.
- INFO `watch: started`: `job`, `backend`, `silent_s`, `tool_s`, `repeat_answer_s`, `repeat_think_s`, `max_total_s` (the long cap on a long turn), `repeat`; the limits this run is held to.
- INFO `watch: loop detected`: `job`, `backend`, `condition`, `kind`, `count`, `limit_s`, `preview` (120 chars); once per new loop (kind + sample), not per poll. DEBUG `watch: loop cleared` when it ends.
- WARN `watch: trip`: `job`, `backend`, `condition`, `ms` (held), `limit_s`, `reason` (the text the owner sees); the run gets killed next (`runner: hook kill`).
- INFO `watch: recovery started`: `path`, `started_at`, `has_output`; boot recovery follows an orphan's stdout. INFO `watch: recovery trip`: `condition`, `ms`, `limit_s`.
- DEBUG `watch: follow read failed`: `path`, `error` (not NotFound); retried next poll.
- INFO `job: phase`: `job`, `phase`; once per label change, not per tick. DEBUG `job: phase cleared`.
- INFO `job: stage done` / WARN `job: stage slow`: `job`, `stage`, `ms`; slow = over the stage's warn threshold. Pinned by `tests/job_phase.rs`.
