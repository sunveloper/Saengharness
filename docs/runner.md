# runner and `!kill`

Runs a backend CLI as a subprocess (+ helpers) and the `!kill` command.

## Files
- `crates/bot/src/runner.rs`: `run_cli`, `RunSpec`, `RunLimits`, `RunHooks`, `Tick`, `Verdict`,
  `RunOutput`, `RunEnd`, `RunError`, `NoHooks`, `DEGENERATE_STREAM_SENTINEL`.
- `crates/bot/src/runner/stream.rs`: `FinishDetector`, follower, `read_tail`, `read_text_file`,
  `looks_degenerate`, `stdout_tail_is_degenerate`.
- `crates/bot/src/runner/args.rs`: `cli_env`, `spill_multiline_args`, `spill_pointer_text`,
  `tool_timeout_ms`, `SECRET_ENV_VARS`.
- `crates/bot/src/kill_job.rs`: `JobProcs`, `kill_jobs`, `kill_jobs_async`, `kill_reply_text`,
  `KillReport`, labels, Thai texts, `is_error_result`.
- Tests: `crates/bot/tests/runner.rs`, `crates/bot/tests/kill_job.rs`, lib `runner::stream::tests`.

## run_cli
- Blocking: call via `tokio::task::spawn_blocking`. `JobObject` is `!Send`; it lives inside.
- io files in `cwd`: `.job_<job_id|anon><log_tag>.stdin|stdout|stderr`; deleted after
  `RunHooks::before_cleanup`. `runner::stdout_path(spec)` = that stdout path. A job's main
  run must use `log_tag: ""`: the ⏳ card reads `session::job_io_paths` (`.job_<id>.stdout`);
  side runs (`.handoff`, `.retry`) tag their own file. Guard:
  `backends::claude_main_run_writes_the_stdout_file_the_progress_card_reads`.
- Env: `env_clear()` then `RunSpec::env` only. Build it with
  `cli_env(std::env::vars(), extra, extra_path, show)`: strips `DISCORD_BOT_TOKEN`, `AZDO_PAT`,
  `CLAUDE_CONFIG_DIR` (`ACCOUNT_ENV`) and the per-turn hook paths `SAENGHARNESS_READ_GATE`,
  `SAENGHARNESS_RULE_HOOK` (`TURN_ENV_VARS`) and every `SAENGHARNESS_MEMORY_*` key (`TURN_ENV_PREFIX`;
  a bot or test started from a Saengharness-hosted session inherits the host thread's, and a child
  would read the host's context / memory DB with the setting off); `extra` sets this turn's own;
  `extra` overrides (ctx sandbox vars go here); `extra_path` prepended to `PATH`;
  `SHOW_TOOL_CONSOLES=1|0`. Keys case-insensitive on Windows.
- Spawn: `common::process::std_command`, `ConsoleMode::Inherit`. Multi-line args spilled to
  `cwd/prompt_full.txt` (`_2`, ...) only when the resolved exe ends `.cmd`/`.bat` (Rust std also
  refuses newline args there).
- After spawn: per-run `JobObject` assign, `children.add`, `children.set_job`,
  `JobProcs::clear_turn_finished(job)`, `RunHooks::on_spawn(pid, exe)`.
- Loop: exit check every 50 ms; every `RunLimits::poll` (default 2 s):
  1. new stdout chunk into `FinishDetector`; seen = `JobProcs::mark_turn_finished(job)`;
     un-seen by a later init = grace timer off, `JobProcs::clear_turn_finished(job)`;
  2. alive `finish_grace` (default 60 s) after the finish event = kill, `RunEnd::FinishGrace`,
     stdout is the normal answer; while `FinishDetector::background() > 0` the grace clock
     restarts each poll, so it counts from the last background task's end;
  3. `kill_on_degenerate` and tail degenerate = kill, `Err(RunError::Degenerate)`;
  4. `RunHooks::on_poll(&Tick)` returns `Verdict::Kill(reason)` = kill, `RunEnd::Killed(reason)`.
     Watchdog (M3.3), agy abort check, parsers plug in here;
  5. job owner-killed = kill (`RunEnd::Killed("owner kill")`).
- Kill = close the run's Job Object (whole tree), `kill_process_tree(pid)` fallback, reap.
- Normal exit: job handle leaked (`std::mem::forget`, `ponytail:` comment) so CLI leftovers live
  until the bot exits, like one bot-wide job. Exit of an owner-killed job: job
  closed, orphans die.
- Errors (`Display` = owner text): `Input` (stdin file write), `NotFound` (resolve NotFound or
  spawn `ErrorKind::NotFound`; hint suffix `\n\nวิธีติดตั้ง:\n<hint>` else
  ` — เช็ก path ให้ตรงกับเครื่องคุณ`), `Degenerate` (`<<degenerate_stream>>`), `Other`.
- No deadline: no numeric `timeout_sec` (⏱️ error).

## FinishDetector
- Line-buffered; partial line waits for `\n`. Only whole lines that parse as a JSON object with
  top-level `type` in `result`/`run_result` or `event == "result"`. Quoted events never fire.
- Error results also count as finish: the turn ended.
- A later `system`/`init` line un-sees it; other events after the finish keep it.
- Gotcha (confirmed 2026-10-26, job 234cd7e4, empty `✅ ... เสร็จแล้ว` reply): claude CLI
  `--resume` of a session whose background task was stopped emits `task_notification`, then
  `result` (`num_turns` 0), then the real turn's `system`/`init`. Before the init reset the
  detector fired on that `result`, the grace killed the real turn mid-tool at 60 s and the reply
  was empty (log: `runner: finish event seen ms=2000`, `grace kill ... ms=60011`, `run done
  len=0`). Fix: `FinishDetector::feed` (`runner/stream.rs`) resets on init; `run_cli` feeds
  every chunk and clears `finished_at` + `JobProcs::clear_turn_finished`. Tests:
  `runner::finish_detector_resets_on_a_later_init_only`,
  `runner::a_new_init_after_a_finish_event_cancels_the_grace_kill`; live S5.42
  (`smoke_finish_resume`). Lesson: a `result` event is not always the last turn's end; never
  reset on any event (hook lines after a real finish would block the grace kill).
- Background tasks: `FinishDetector::background()` = `tasks` length of the last
  `system`/`background_tasks_changed` line (init keeps it). Claude stream order (spike
  2026-10-29): `background_tasks_changed` [task] > `task_started` > `result` > ... task ends >
  `task_updated` / `task_notification` > `background_tasks_changed` [] > new `init` > second
  `result`, then the CLI exits. The reply = the last `result` (the follow-up turn), and it
  arrives only when every task ended. Ceiling: watch `max_total` (hook kill); `!kill` and
  restart still kill the tree.
- Gotcha (confirmed 2026-10-29, log `runner: grace kill, answer kept ... ms=60010 reason=alive
  after finish event`): before the hold, the grace killed every Agent-tool sub agent and
  `run_in_background` shell 60 s after the answer (they live in the CLI's tree; sub agents
  reported "you rejected"). Fix: `runner/stream.rs` count + `run_cli` hold + `watch.rs`
  silent/tool hold. Tests: `runner::finish_detector_counts_the_latest_background_task_set`,
  `runner::a_running_background_task_holds_the_grace_kill_until_it_ends`; live S5.43. S5.42
  turn 1 now needs a hook kill at finish to leave a stopped task. Lesson: "alive after
  `result`" is not "hung" for claude; read the stream's task set before killing; a detached
  spawn is no fix (sub agents run in-process, and it loses `!kill`).

## !kill
- `JobProcs` (one per bot, `Arc`): `children: ChildRegistry`, owner-killed set, finished set.
- `kill_jobs(procs, running, cancelled, kill)`: `running` = the thread's running job ids;
  `cancelled` = labels the caller already cancelled (`backoff_label`, `check_label`). Marks
  owner-killed BEFORE each kill. No pid target: `any_pid_missing = missing && cancelled empty`.
- `kill_jobs_async(Arc<JobProcs>, running, cancelled)`: real `kill_process_tree` off the runtime.
- `kill_reply_text(&KillReport)`: the one reply for `!kill` and the 💀 button.
- Wired: `Commands::kill(cid)` (`dispatch/commands.rs`) = `JobControl::running` + `cancel_pending`, `kill_jobs_async`, `kill_reply_text`; `!kill` and the 💀 click (router defers first) both call it. Never ephemeral.
- Job end: `pop_owner_killed(job)` true = post `killed_result(job, result)`: finished turn and
  non-error result = `OWNER_KILLED_ANSWERED_RESULT\n\n<result>`, else `OWNER_KILLED_RESULT`.
  Consumes the finished mark. Pipeline must also `clear_turn_finished(job)` at turn end.
- Multi-run turns (harness M5.11, claude M5.15): one check, `Backends::owner_killed(backend,
  channel, job, stage)` (`backends.rs`, = `procs.is_owner_killed(job)`); claude reaches it through
  `TurnEnv::owner_killed(stage)`. The generic tree kill takes `saengharness harness run` and its
  bash/tool children (Job Object + `kill_process_tree`). Checked after the handoff run and after
  the main run: killed = return `OWNER_KILLED_RESULT` at once (no seeded main run, no idle /
  stale-resume retry, no degenerate arm; harness main run still records the partial session
  size; claude keeps id + rollover state). INFO `job: owner kill, turn stopped`
  `backend=harness|claude` `stage=handoff|main`. agy has no handoff run; its only retry follows a
  stall verdict (bot kill), not an owner kill. Harness idle retry: the 15 s wait is
  `JobProcs::wait_between_runs` (registered, no pid); `kill_jobs` wakes it and reports
  `retry_wait_label` (`` `job` (retry wait) ``), INFO `job: kill wait`; then `stage=retry wait`
  (no retry spawn) or `stage=retry` (retry run killed: no degenerate arm, no reply). Both keep
  the partial size.
  Session keeps the interruption snapshot: [harness](harness.md). Smokes S5.7 (harness), S5.23
  (claude handoff), S5.37 (retry wait).

## Backends
- `backends::Backends::run(&self, backend, prompt, channel_id, job_id) -> String`: blocking
  (`spawn_blocking`); the job consumer's `jobs::RunBackend`. Files: `src/backends.rs`,
  `src/backends/claude_env.rs` ([claude](claude.md)), `src/backends/agy_turn.rs` ([agy](agy.md)),
  `src/backends/harness_turn.rs` + `src/harness.rs` (harness, below).
- Flow: key not in `dispatch::BACKENDS` -> "❌ backend `<k>` ถูกถอดออกจาก Saengharness แล้ว — เหลือ …";
  budget gate skipped (`ponytail:`); `JobPhases::backend_started`;
  claude / gemini / harness turn; `auth_hint` (🔑 line on an error result matching the auth regex, once);
  `backend_finished(is_error_result)`.
- Boot supplies `backends::Deps`: settings, `SessionStore`, `Models`, `AccountEnv` (impl for
  `claude::account::Accounts`), `Rules`, `JobProcs`, `JobPhases`, `Snapshots`, `pending`
  (`Shared.pending`), exe, home, ctx db, lounge URL, `spawn` = `backends::real_spawn()` (tests: a fake).
- Every run gets `watch::WatchHooks` + `PidMarker` (`on_spawn`: job id non-empty =
  `Pending::update_pid(job, pid, session::expected_child_image(exe))`; fail = warn) (agy: plus
  `StallHooks` via `backends::Both`, first `Kill` wins). Test: `tests/backends.rs`
  `a_spawn_records_the_cli_pid_on_the_pending_marker`. A trip is kept per job: consumer calls `take_trip(job)` and posts `watch::trip_notice`.
- Follow-up chips: claude from `ClaudeResult.chips`, gemini via `strip_and_extract_followups`
  (raw text kept when the strip leaves nothing and no chips); `take_followups(cid)`.
- Prompt assembly is the consumer's: `run` sends `prompt` as given. Not
  done here: carryover / turn memory / feedback / review nudge (M4), repo map / rule context (M5),
  goal, tree-watch. The reply-language anchor and the new-thread prime are the
  consumer's ([jobs](jobs.md#flow-run_job)); `run_claude(.., account)` takes a forced account
  (pre-open ping).
- Harness turn (`Backends::run_harness(backend, ..)`), M10.4b: one
  profile-driven path; dispatch `harness::variant(backend)` (key `anvil` / `anvil:<profile>`; the old `harness` key reads the same).
  - Profile = `profiles::profile_for(settings.config_file(), sessions.dir(cid), [anvil]
    default_profile)` ([harness](harness.md#profiles)), read every turn. `Err` (no profile, bad
    file: "❌ ยังไม่มี profile …" / "❌ อ่าน profile ไม่ได้: …") = reply, no spawn, WARN `harness:
    turn refused`; an armed `--force-new` stays armed.
  - Env (`harness_turn::profile_env`): `SAENGHARNESS_LLM_BASE_URL` = provider `base_url`,
    `SAENGHARNESS_LLM_API_KEY` = provider `api_key` if non-blank, `SAENGHARNESS_CONTEXT_TOKENS` = thread
    `local_ctx` budget (`sessions.get_local_ctx`) else profile `context_tokens`, `SAENGHARNESS_LLM_EFFORT`
    = profile `effort` if set, `SAENGHARNESS_LLM_PROVIDER` = provider name, `HARNESS_VISION` = `[anvil] vision` as `true`/`false`
    on every profile (`false` for an endpoint without image input: an image in `read_files` then returns OCR
    text only, harness.md#images).
  - Session file `main.json` (`harness::SESSION_ID`), rollover state `harness_rollover.json`
    (`HARNESS_STATE_FILE`) for every profile.
  - Session dir = `sessions.prepare(cid)`; ping = throwaway `ping_dir`, removed after.
  - Spawn `Program::SelfExe` (= `ProgramInputs.self_exe` = `Deps::exe`, else `current_exe`) with
    `harness::argv(dir, model, cwd, force_new)`: `harness run --headless --session-id main
    --session-dir <dir> --agent <orchestrator::mode: base3 | orchestrator> --json --model <profile model, as is> [--cwd <pending repo,
    if a dir>] [--force-new]`; cwd = session dir.
  - `--force-new` = `sessions.consume_force_new` (consumed before the run). Fresh (force-new or
    no `main.json`) non-ping turn: stdin = `session_prefix(prompt)`, else the prompt.
  - Env = `cli_env` (token/PAT stripped) + the profile env + `HARNESS_LOG_LEVEL` (env, default `debug`).
  - Log INFO `harness: turn start` `profile`, `model`, `source` (`Pinned | Default | First`).
  - Renderers (`badge_pick`, `models.resolve`, peak gate) read the same profile
    (`Models::backend_profile`, M10.4e); `model.txt` is ignored for harness keys.
  - Reply = `harness::parse_result(stdout, stderr)`: run_result text (think stripped; an ask turn
    or a marker-only final reply keeps the 3000-char stream tail — job 99ed2fe2: answer text, then
    a tool call, then the marker alone) + `format_ask_user_block`) > streamed text > errors "; " >
    ask block > raw stdout when no typed event > `NO_REPLY_MARK` + stderr diagnostics (1500-char
    tail, no debug/info/usage lines). run_result error -> "⚠️ Harness error: msg". Spawn error ->
    "❌ Harness error: e".
  - Log "harness: turn done" with `usage_totals` (calls, input, output, cache_hit) of the
    `SAENGHARNESS_USAGE` lines. Phase: 🟡 "backend (Harness) call 1: Running" -> ✅ "backend (Harness): Done".
  - Compaction notice: `harness::compact_notice(stderr)` counts `[..] [harness:info] Context
    compaction completed {..}` lines (line start only; quoted `[thinking]` text ignored) ->
    `🗜️ Harness compact context แล้ว {count} ครั้ง (~{pre}k tokens) — รายละเอียดเก่าถูกสรุป`, pre =
    last `context_token_count` / 1000 half-even; put in front via `with_rollover_notice`.
  - Session size: after every turn `harness::last_call_input(stderr)` (last positive `input` of a
    `SAENGHARNESS_USAGE` line) -> `prefix_tokens` in `<session dir>/harness_rollover.json`
    (`HARNESS_STATE_FILE`). Save failure: WARN, turn unaffected.
  - Rollover (tokens only, non-ping turn that would resume): `should_rollover(0, prefix_tokens,
    false, Limits{max_turns 0, max_tokens, push_min_tokens 0})`.
    `max_tokens` = thread `local_ctx` rollover, else setting `ANVIL_ROLLOVER_TOKENS` (`[anvil]
    rollover_tokens`) through `harness::rollover_threshold`: `0` (default, owner 2026-11-03) =
    80% of the profile's `context_tokens` (unset = 400000 -> 320000), whole thousands; `< 0` =
    never; any other value as is (was a fixed 400000 for the 1M windows, 2026-10-26).
    Manual compact (owner 2026-12-10, [design](designs/manual-compact.md)): `compact_offer::mode(ANVIL_AUTO_ROLLOVER, kind, reached, prefix, threshold, window = local_ctx budget or profile `context_tokens`, armed)`;
    `kind` = `pending.kind(job_id)` (empty job id = Owner). `Auto` (auto on, or kind != Owner) and `HardCeiling` (prefix >= 2 x threshold) = the rollover below; `Armed` (`compact_offer.json`, set by the button) = `Backends::anvil_compact_session` (the `!compact` body, deterministic) before the prompt, its reply line in front of the turn's reply, failure = WARN `harness: armed compact failed` and the prompt still runs, offer state cleared either way; `None` = INFO `harness: rollover skipped reason=auto_off`. Every decision logs INFO `op=harness.rollover pre=...`. A rollover or compact clears the offer state. Turn end: `jobs.rs post_compact_button` (owner turn, no error) asks `RunBackend::compact_offer_info(backend, channel)` (anvil, agy) and, when `compact_offer::offer` says so, posts the separate `compact_button::card()` (custom id `saengharness:compact:arm`; own card, not the feedback card's row: that only exists after a verified turn) and stores `last_offered`; the click (`router.rs compact`) toggles `armed` (INFO `op=compact.button outcome=armed|disarmed`). `!harnessnew` armed = plain `--force-new`, no rollover, state reset.
    0. Cap guard (owner 2026-11-16, jobs 948a20f6 / 85c56495): a thread-keyed turn on the
       bot's cc-api (`on_cc_api`) whose pinned account `cap_hit` says is at its cap spawns
       nothing: reply = `claude::run::cap_text` (the limit card reads it), WARN `harness: rollover
       deferred` (account, window, reset_at), size + `main.json` untouched, so the next turn
       (after the card's pick or the reset) rolls over with a real handoff. Before: the handoff
       got the cc-api's 400 `cap_text` (no summary -> transcript fallback: owner messages + git
       diff stat, none of the session's own work), then the `--force-new` run failed the same
       way, 150 ms per `continue`, and a successful forced-new run would have dropped the real
       history for that fallback. Not for a non-cc profile or a turn under the threshold. Tests
       `harness_rollover::a_rollover_on_a_capped_cc_account_spawns_nothing_and_answers_the_cap`,
       `..::a_capped_account_does_not_stop_a_turn_under_the_threshold_or_another_provider`; smoke
       S11.175 (real cc-api routes + real harness binary, stub upstream).
    1. Handoff run: same session, no `--force-new`, stdin `handoff_prompt(CLAUDE_HANDOFF_MAX_CHARS)`, log tag `.handoff`.
       Summary = `harness::handoff_summary(stdout)` (final run_result text, think stripped; empty
       = None; a tool call is WARN only). Spawn error / no summary: transcript fallback.
    2. Seed = `claude::run::seed_from("session too large (tokens)", summary, entries,
       render_compacted(transcript, cold_verbatim_turns) (owner messages only, [session](session.md#transcript)), git diff --stat, CLAUDE_SEED_MAX_CHARS)`
       (the transcript only without a summary, `fit_seed`); stdin = rules + repo rules +
       `seed_then_prompt(seed, prompt)` joined by `SEPARATOR`. Repo rules =
       `repo_rules_context_with(repo, true)`: the directive + `CLAUDE.md` only (the first of
       `AGENTS.md`/`CLAUDE.md` and any copy of it is skipped: the fresh session's system prompt
       fences it, [harness](harness.md#system-prompt)). `seed_then_prompt` moves a
       `[Gate resolved …]` block (`gate::RESUME_HEADER` .. `RESUME_END`) from the prompt to
       before the seed (feedback theme 9; INFO `rollover: gate answer placed before the seed`).
    3. Run `--force-new`; state reset. Reply led by `size_notice(reason, summary|transcript)` +
       digest line via `with_rollover_notice` (same text as the claude rollover).
  - Inject dedupe (feedback theme 8, 2026-11-24; per block since design prompt-injections step 2,
    2026-12-07, [prompt-injections](prompt-injections.md#once-per-session-claude-and-anvil-design-step-2)):
    `Backends::turn_inject_blocks(backend, cid)` rebuilds the static blocks `Jobs` appended:
    `goal_contracts` (contracts part of `Goals::turn_parts`; the goal / gates / prefs state is
    never stubbed), `owner_emails`, `keeper` (no `send_file` on Anvil).
    `claude::run::dedupe_inject(prompt, blocks, resumed, state.inject_hash, "anvil")` replaces
    each one whose sha256 equals its entry in `harness_rollover.json` `inject_hash`
    (`name=hash;name=hash...`) by `inject_stub(name)` (`goal_contracts` = `INJECT_UNCHANGED_STUB`)
    when `resumed` (not force-new / fresh, `main.json` mtime < 30 min = the harness cache-expiry
    gap, `session_warm`). An old bare hash matches no block: that turn sends all whole.
    After the run the hashes are saved (`save_inject_hash`) unless the run compacted
    (`compact_notice`); `!compact` clears them; a rollover resets the whole state. Not for a ping.
    INFO `op=turn.inject.stubbed backend=anvil blocks=..`; WARN `harness: session age unreadable`
    (blocks sent whole).
    Tests `harness_rollover::a_resumed_session_gets_the_unchanged_inject_block_as_a_stub`,
    `..::a_rollover_turn_reads_the_gate_answer_before_the_handoff`,
    `..::a_rollover_resends_the_rules_then_the_repo_rules_before_the_seed`; smoke S11.260.
  - Idle retry x1: reply contains `IDLE_TIMEOUT_MARK` (= `common::llm::IDLE_TIMEOUT_PREFIX`,
    emitted by the harness idle guard, see [llm](llm.md)) (non-ping) -> sleep `IDLE_RETRY_DELAY`
    15 s (`Backends::with_idle_retry_delay` in tests) -> same session, no `--force-new`, stdin
    `IDLE_RETRY_PROMPT`, tag `.retry`; reply = `IDLE_RETRY_NOTICE` + retry result. A second
    timeout is shown as is. Retry spawn error -> "⚠️ connection ค้าง — retry ล้มเหลว\n{e}\n
    ลองส่งข้อความใหม่อีกครั้ง\nดู log: `saengharness diag job {job}`". Spawn errors are never retried.
  - Ask-back: `harness::ask_events(stdout)` stashed per channel (none = cleared);
    `Jobs` delivery `take_asks` -> body `strip_ask_block`, then `ask_card(asks)` after the answer;
    the follow-up chips are dropped (ask card wins). Durable ask gate: M6.
  - `!harnessnew` (docs/dispatch.md): `JobControl::arm_force_new` = `sessions.arm_force_new`.
  - Degenerate reply (`harness::collapsed(stdout, reply)` or `RunError::Degenerate`; every
    variant also kills on a degenerate stream, `kill_on_degenerate` true since M10.3): non-ping turn arms
    `sessions.arm_force_new(cid)` (next turn `--force-new`), WARN `harness: degenerate reply;
    force-new armed`; reply `harness::degenerate_notice(display)`.
  - Turn stats: `harness::turn_stats(usage)` stashed per job (`Backends::take_turn_stats`),
    shown on the job summary card ([jobs](jobs.md#job-summary) tokens + cost).
  - Not yet (`ponytail:` in `harness_turn.rs`): step-cap auto-resume, rule-hook /
    read-gate env.
  - Gotcha, tests run inside a harness turn (2026-10-26, confirmed): `harness_runs_the_pinned_profile_*`
    fails `blank key: no header` (left `Some("saengharness-thread-<id>")`), `harness_default_profile_*`
    gets effort `medium`, also on `origin/main`. Cause: the hosting turn's `SAENGHARNESS_LLM_API_KEY`,
    `SAENGHARNESS_LLM_{BASE_URL,EFFORT,PROVIDER}`, `SAENGHARNESS_CONTEXT_TOKENS`,
    `SAENGHARNESS_MAX_OUTPUT_TOKENS` pass through `cli_env`. Fix: `env -u` each before `cargo test`.
    Still red under a harness host (also on `origin/main`, cause not traced):
    `harness_rollover::the_{rule_hook,memory_tool,read_gate}_*`.
  - Tests: `tests/harness_result.rs` 11 (recorded events, compaction notice, per-variant argv);
    `tests/harness_rollover.rs` 27 (size parse, rollover/handoff/seed, `--force-new`, idle retry,
    retry-wait/retry-run kill, failed forced-new keeps the size, refusal keeps the marker, ask
    stash); smokes S5.1 `tests/smoke_harness_backend.rs`, `tests/smoke_harness_compact.rs`,
    S5.2 + S5.3 + S5.35-S5.37 `tests/smoke_harness_rollover.rs`, S5.4 + S5.5 + S5.9 `tests/smoke_harness_providers.rs`.
  - Logs: INFO `harness: rollover` channel, job, prefix, threshold, reason; WARN `harness: handoff
    failed` error / `harness: handoff gave no summary` fallback / `harness: handoff called a tool`;
    INFO `harness: rollover seeded` summary, seed_len, turns; WARN `harness: idle timeout;
    retrying once` delay_ms; INFO `harness: idle retry done` timed_out_again; WARN `harness: idle
    retry failed` error; WARN `harness: forced-new run failed; size not reset` channel, job,
    fallback (the stored size resets only after a forced-new run succeeds, so a failed rollover
    rolls over again next turn); INFO `harness: ask_user stashed for the ask card` count; WARN `harness:
    rollover state save failed` path, error.
- Tests: `tests/backends.rs` 30 (fake spawn, no CLI; variant prechecks/env/model, degenerate
  auto-arm).

## Still to wire
- Parsers that see a finish event call `JobProcs::mark_turn_finished`.
- Hooks: pending marker pid + expected image in `on_spawn`; preserve logs / trace capture in
  `before_cleanup`.
- `ensure_hidden_console` once at boot (not per run).
- 💀 `kill_button()` (`saengharness:kill`) rides the ⏳ connecting card (`Jobs::start`; test `jobs.rs` `the_connecting_card_carries_the_kill_button`).

## Log lines
`runner.rs`, `runner/args.rs`. `job` = `-` outside a job.
- INFO `runner: spawned`: `job`, `backend`, `program`, `pid`, `cwd`, `count` (args after spill), `stdin` (bool).
- ERROR `runner: spawn failed`: `job`, `backend`, `program`, `error`; the CLI never started (also posts to Discord).
- INFO `runner: multiline arg spilled`: `program`, `path`, `len`, `reason`; a `.cmd` shim arg went to a file.
- WARN `runner: spill failed, arg kept inline`: `path`, `len`, `error`; cmd.exe will cut that arg at the first newline.
- WARN `runner: stdin file not written`: `job`, `path`, `error`; run aborted as `RunError::Input`.
- INFO `runner: finish event seen`: `job`, `backend`, `ms`; finish detector fired, grace timer starts.
- INFO `runner: turn resumed after finish event`: `job`, `backend`; a `system`/`init` after the finish event, grace timer off.
- INFO `runner: finish grace held for background tasks`: `job`, `backend`, `tasks`; once per hold, the grace waits for them.
- WARN `runner: grace kill, answer kept`: `job`, `backend`, `ms` (since finish event), `reason`; CLI hung after finishing.
- WARN `runner: degenerate tail, killing`: `job`, `backend`, `ms`; stdout tail repeats, run ends `Degenerate`.
- WARN `runner: hook kill`: `job`, `backend`, `reason`; watchdog (or other hook) asked for a kill.
- INFO `runner: owner kill`: `job`, `backend`, `reason`; `!kill` reached a CLI started after it.
- ERROR `runner: wait failed, killing`: `job`, `backend`, `error`; `try_wait` errored, tree killed.
- INFO `runner: exit`: `job`, `backend`, `pid`, `ms`, `code` (`Some(n)`/`None`), `outcome` = `exited` | `finish-grace` | `killed` | `error`. One per spawn; pair with `runner: spawned` by `pid`.
- WARN `runner: run failed`: `job`, `backend`, `reason` = `input` | `not found` | `degenerate` | `other`, `error`.
- DEBUG `runner: io file not removed`: `job`, `path`, `error` (not written at INFO file level).
- WARN `runner: read tail failed`: `path`, `error`, `reason`; `runner/stream.rs` `read_tail` returned empty text.
- WARN `runner: read output failed`: `path`, `error`, `reason`; `runner/stream.rs` `read_text_file` returned empty text.
