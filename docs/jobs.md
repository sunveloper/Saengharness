# Job consumer

Runs each `dispatch::Job` on a backend and delivers the answer. Code: `crates/bot/src/jobs.rs`,
`jobs/followup.rs` (pure follow-up rules), `jobs/recovery.rs` (restart recovery),
`jobs/summary.rs` (job summary card). Covers the
job queue, result delivery, pending recovery and auto follow-up.

## API
- `trait RunBackend: Send + Sync`: `run(backend, prompt, channel_id, job_id) -> String` (called
  in `spawn_blocking`); defaults `take_followups(cid) -> Vec<FollowupChip>`,
  `take_trip(job_id) -> Option<(String, Trip)>`, `take_invalidated(cid) -> bool`.
  `impl RunBackend for Backends` delegates every method.
- `Shared{procs, phases, sessions, live, snapshots, pending: Arc<Pending>}` (Clone): state the
  consumer, `Commands` and `Backends` share. `Parts{shared, backend, queue, outbox, cards,
  download, limits}`.
- `Jobs::new(Parts) -> Arc<Jobs>`; `run_loop(rx)` drains the dispatcher queue;
  `start(job, attempt) -> job_id` (spawns, returns at once); `start_watching(job) -> (job_id, oneshot::Receiver<(is_error, result)>)` (receiver closes empty when the job ends without a result; [kanban](kanban.md); `JobControl::start_watched`); `is_running(cid)`;
  `note_thread_name(cid, name)`; `stash_material(msg_id, own, forwarded)`;
  `resolve_backend(cid)` (thread name binding, else `SessionStore::get_backend`);
  `Job.backend: Option<&'static str>` overrides it for one turn (the session-limit retry), never
  binds the thread;
  `set_session_limit(Arc<SessionLimit>)` (once, `lifecycle.rs` after the commands are built):
  every job result goes to `notify_job_result`; a claude error result with `session limit` goes
  to `SessionLimit::offer` with `parse_reset_time` and the streamed partial
  ([claude-accounts](claude-accounts.md#session-limit-picker-session_limitrs)); a turn `run_turn` refused at the
  account cap (`cap_text`) takes the same path ([thread failover](claude-accounts.md#thread-failover));
  `click(&Click) -> bool` (follow-up card buttons); `recover_pending() -> count`.
- Free: `new_job_id()` (8 hex), `format_job_duration(secs)`, `model_label(backend, model)`,
  `same_text(a, b)` (whitespace-insensitive).
- Job pick (`job_badge` / `waiting_phase` removed 2026-11-03: the ⏳ card's model line names the
  pick, the bot phase is the bare `WAITING_PHASE` = `Waiting for backend`): model label per backend (`model_label`: claude `claude_model_label`, gemini
  `agy::profile::model_label`, else the value unchanged (harness = `profiles::label` from
  `Models::backend_profile`, e.g. `box · openai/gpt-x`, every harness key since M10.4e);
  account = the thread's own account (`pick.account` = pin, lost pin, else `effective_dir`) as
  `account_ui::mask_email(account_label(dir))`, claude, or harness whose profile's provider is
  this bot's cc-api (`Backends::on_cc_api` = the same `cc_api::serves` test that sends the thread
  key; account = `AccountSource::thread_account(cid)`, never pins; owner, 2026-10-26);
  empty parts dropped (no model / no effort ladder = no part; `Models::resolve` gives effort
  `None` without a ladder). `run_job` reads the pick once at job start from
  `RunBackend::badge_pick(backend, cid)` (default `(None, None, None)`; `Backends` = harness with a
  profile: `(label, effort, cc account)` from `Models::backend_profile` (effort = the thread's
  `harness_effort.txt` pin, else the profile's; [harness](harness.md#profiles)) (thread rename
  uses the same `.0`), else `Models::resolve(backend, cid, pin=false)`, one extra `model resolved`
  log line per job); the one pick becomes the job's `summary::Summary` head (`job_id`, backend,
  model, effort, account), shared by the ⏳ card ([progress](progress.md) job field) and the job
  summary card. Live progress off, the connecting line is ``⏳ job `{id}` Working…``. Gotcha: a mid-job agy effort retry or a claude account switch does not update the pick.
  Thread names keep the backend label only.

## Job summary
Owner 2026-11-03 (design A3, replaces the one-line answer header `✅ job `id` เสร็จแล้ว
[Claude][…][3s]:`): every finished turn posts one embed BEFORE the answer, the answer follows as
plain chunks. `jobs/summary.rs`: `Summary{error, job_id, secs, backend, model, effort, account,
limits, stats, output_keys, mode}` -> `summary_embed` -> `send_job_result(.., summary: Some(embed))`.
`mode` = `RunBackend::agent_mode` via `job_head` (O.M7b): an orchestrator turn's model line reads
`🤖 Anvil ▸ 🎼 Orchestrator ▸ ...` ([orchestrator mode](orchestrator.md#mode)).
```
✅ Job 269c5140                                  <- title; ❌ on error; side bar DONE_COLOR / ERROR_COLOR
🤖 Harness ▸ cc ▸ Opus 5.5 ▸ 🎚️ Medium           <- backend label, model, effort
👤 own...one@example.com · 📁 .claude-2 ·⏱️ 17s  <- account (email, folder), duration
                                                <- blank line between groups
⬆️🔥 `3.8k` · ⬆️💾 `  2.1k`                    <- uncached input · cache write (code spans)
⬇️🔥 `1.2k` · ⬇️💾 `135.1k`                    <- output · cache read
⚡ 70.6 tok/s                                  <- output tokens / the turn's own clock (`⏱️`)

⏳ 5h ▰▱▱▱▱▱▱▱▱▱ 1%                            <- limit_bar: 10 cells, 1-14% = 1, +1 per 10% from 15, 95%+ = 10
📅 7d ▰▰▱▱▱▱▱▱▱▱ 16%
💵 $0.0650 · Σ $0.2552                          <- turn, thread total (`turn_usage::usd`)
```
- Layout (owner 2026-11-06; was no blank line, 2026-11-03): `summary::body_lines(s, extra)` is
  the one body for this card and the live ⏳ card's job field ([progress](progress.md); `extra` =
  its counts + status lines). Groups head / `token_lines` / `meter_lines` (limits + cost) /
  `extra`, one blank line between non-empty groups. Each token figure is an inline code span
  (monospace) right-aligned per column with no-break spaces (U+00A0, `PAD`; Discord keeps them
  in a span). Figure spaces (U+2007) in the proportional font skewed the columns (owner
  2026-11-06). A zero cache-*read* part is dropped and a lone `⬆️🔥`/`⬇️🔥` stays; a missing
  cache-*write* counter says `—` instead ([cache write](token-usage.md#cache-write-owner-2026-11-21):
  only the bot's own Anthropic routes send one, so dropping it read as a broken card).
- Rate line (owner 2026-11-21, item 3): `⚡ 70.6 tok/s` closes the token group, computed by
  `summary::tokens_per_sec(output, secs)` = the turn's output tokens over the same `⏱️` wall
  clock the head shows (`{:.1}`, `None` when either side is unknown, so a turn with no counted
  output or no elapsed second yet has no line). One helper, both cards: this card's `secs` = the
  job's duration, the ⏳ card's = its tick's elapsed. Not the provider's own rate: a hosted turn
  reports no per-call `timings`, and the prompt-eval card's `tokens_per_sec` is that other figure
  of an eval run ([prompt-eval](prompt-eval.md)), not this turn's.
- Model line: an Anvil `provider · model` label (already display names, `profiles::label`)
  splits on `profiles::LABEL_SEP` into two parts; a part equal to a `CLAUDE_MODEL_CHOICES` `api_id`
  shows its label (`claude-opus-5-5` -> `Opus 5.5`); effort =
  `backend_taxonomy::effort_label` (`xhigh` = `Extra`; [dashboard](dashboard.md#backend-taxonomy)).
- Account line: claude, or an Anvil key (`harness::backend_profile`); `email - folder` splits into
  `👤` + `📁`, a label without ` - ` is `👤` when it holds `@`, else `📁`. No account = the line is
  `⏱️` alone (owner asked model first so a provider without email still reads well).
- Limits (owner, 2026-10-26 usage part): `RunBackend::usage_limits(backend, cid)` after the turn
  (`spawn_blocking`) = `Backends::usage_limits` = `Accounts::usage_limits(pick.account)` =
  `claude::usage::limits` of the account's payload hook (fresh, else last known) =
  `Limits{five_hour: Option, seven_day: Option}`; claude, or harness on the cc-api (same account);
  each bar only when its window is read (a plan without a 5h window, e.g. Ultra, shows `📅` alone;
  owner 2026-11-06); no data = no limit lines.
- Tokens + cost (owner, 2026-10-26 token part): `RunBackend::take_turn_stats(job)` = the harness
  turn's `harness::turn_stats(usage_totals(stderr))` stashed per job = `TurnStats{tokens, cost}`
  (`TurnUsage::from_harness` buckets: input = uncached rest, cache read/write separate), then
  `record_usage` sets `cost = (turn, Ledger::thread_cost)` when the model is priced
  ([token-usage](token-usage.md) header cost); harness only, no marker = no token lines. Claude CLI
  and agy turns have no stats here (no token lines).
- Delivery (`out::send_job_result`): the card is sent first, the chunks follow, none pinged
  (with no summary, chunk 0 pings: outbox redelivery, tests); empty body (streamed narration already showed it) = the card alone. A
  failed card send stops the chunks: `Delivery::unsent` = every chunk, the outbox redelivers the
  text; the card itself is not redelivered. Restart recovery (`recover_one`) posts no card.
- Owner ping (owner 2026-11-03): one lone `<@owner>` message (`Out::ping`, `DeleteButton::Never`,
  no owner id = nothing sent) is the job's LAST post: after the summary card, the answer, sent
  files, the watchdog notice, the gate / ask / follow-up / goal / preference cards and
  `after_turn` (continue, chain, goal-loop notices, which no longer ping); skipped when the thread
  was gone (`delivery.dropped`). `Cards::send` pings for no card kind (the ask card pinged before).
  Tests `owner_mention::a_summarised_answer_pings_nobody_and_the_lone_ping_carries_the_mention`,
  `jobs::the_owner_ping_is_a_lone_last_message_after_every_card`; smoke S11.110.
- Language: emoji + numbers, no `t!` text (same in TH/EN).
- Tests: `crates/bot/tests/job_summary.rs` (layout, partial data, bar), `out.rs`
  `the_summary_card_goes_first_and_nothing_pings`, `a_failed_summary_card_queues_the_whole_answer`,
  `jobs.rs` `the_summary_card_names_the_pick_*`, `a_harness_cc_summary_carries_*`. Smokes S8.17,
  S9.27, S5.1 read the card back from Discord. Unverified: the look in a real client (mobile).
- `impl dispatch::commands::JobControl for Jobs`: `running`, `owner_spoke`, `continue_on`,
  `continue_take`, `backend`, `display_name`, `repo` (`load_pending_repo`),
  `clear_reset(cid)` (owner 2026-11-18): `end_memory_session(cid, "clear")` only; the thread
  is deleted next, so no `/clear` job and no rules re-prime. `Jobs.me` (`Arc::new_cyclic`)
  gives `&self` methods an `Arc`. `mute_carryover(repo)` =
  `SessionStore::mute_carryover` (table `clear::CARRYOVER_SCHEMA`, a MIGRATIONS step).
- `RunBackend::rules_text()` (default `""`; `Backends` = `Rules::load_rules_text`).
- `RunBackend::prime_sections(backend) -> Vec<String>` (default empty; `Backends` = the
  `Rules::rules_section` text when non-empty, i.e. empty when the global sync delivered the
  rules), `reply_language()` (default `Thai`; `Backends` = `clear::resolve_reply_language` of
  `REPLY_LANGUAGE`, read per call), `ping_new_thread(backend, cid)` (default `""`; `Backends`
  = `Backends::ping_new_thread`). `JobControl::ping_new_thread` (default `""`) = the
  `RunBackend` one; the dispatcher's pre-open ping ([dispatch](dispatch.md)).
- ⏳ connecting card carries the 💀 `kill_button()`.

## Wiring
- `lifecycle::run_with(.., Some(Wiring{backend, commands}))`; closures get `&Shared` so
  `Backends::new(Deps{sessions, procs, phases, snapshots, ..})` and `Commands{jobs, procs,
  accounts, models, progress: shared.live, limit, usage}` share the consumer's state.
- Production: `lifecycle::wiring::build(Env)` ([lifecycle](lifecycle.md#wiring)); `src/main.rs`
  calls it, then `run_with`.

## Flow (`run_job`)
1. Per-channel tokio `Mutex`: one turn per channel; a second job waits.
2. Bot turn (`attempt > 0`) on a closed/archived thread: drop.
3. Prompt = text + forwarded text + read attachments (`stash_material` by message id,
   `attachments::read_attachments` into the session dir). Empty: nothing runs.
4. ⏳ on the asking message; LiveProgress card ("connecting") when live is on for the channel.
5. Pending marker written (`Pending::write`, bare prompt). `job.new_thread`: prompt +=
   `"

" + clear::reply_language_directive(reply_language())` (the transcript keeps the anchored prompt). Under the lock, `job.new_thread` first runs
   `prime_new_thread` (phase `Preparing prompt: new thread setup (default skills + rules)`; before it `Preparing prompt`, after the reply `Sending result`):
   `clear::new_thread_priming_text(prime_sections, language)` = anchor, `PRIMING_INTRO`,
   sections, anchor; `None` (no sections) = no call; else one `run(backend, text, cid, "")`,
   reply never shown, error only logged (new-thread prime). Skills are
   not wired (M7): rules is the only section. Then backend `run` in `spawn_blocking`.
   Harness backend (`backend == HARNESS`): no `prime_new_thread` call; the first turn =
   `clear::folded_rules_text(prime_sections)` (`FOLDED_INTRO` "context, not a task", sections,
   `---`, "The owner's message:") + prompt + anchor; no sections = prompt + anchor. Why: a
   harness model took the "acknowledge only" prime as a task, ran tools 8+ min with no job id
   (no watchdog, no progress) while holding the channel lock
   ([new-thread prime hang](#new-thread-prime-hang-2026-10-29)).
6. After: marker deleted, `procs.clear_turn_finished(id)`, transcript appended only when not
   `is_error_result`, ⏳ off, ✅ or ❌.7. Body = streamed text when the live card streamed the same answer (`STREAM_WAIT` 10 s, `same_text`), else the result; a feedback turn (`Job.kind == TurnKind::FeedbackAsk`, never the prompt text) stores its `<llm_feedback>` block (one repair turn when the block did not read, `llm_feedback::repair_prompt`) and its body becomes the one confirmation line ([llm-feedback](llm-feedback.md)); [job summary](#job-summary) card, then the chunks via `send_job_result` (never ephemeral). Then a policy violation of the turn (`take_violation`: ⛔ notice, `PolicyResume` turn or the strike card, [orchestrator](orchestrator.md#kill-switch)), trip notice (`take_trip`), ask card (`take_asks` non-empty: body `strip_ask_block`ed, `ask_card`, chips dropped), else follow-up chips card (`take_followups`; with `!auto` on for the thread the allowed chips are queued as the next turns instead and only the commit/merge/test leftovers get the card, [auto-chip](auto-chip.md)),
   one card per stored `SAENGHARNESS_PREFERENCE` marker ([preferences](preferences.md); markers stripped from the body before it is sent), `sync_thread_name`, then `after_turn`.
   Before `next_turn::Facts`: `Jobs::flush_held(ch, id, gate_open || asked_user)` ([held-message](held-message.md#wiring)): `take_queued` -> one `Job{kind: Owner, message: first card's asked}` with `flush_prompt`, cards repainted `Sent`; this job's other unsent cards repainted `View::TurnEnded`. Runs on error and 💀-killed turns too (same finish path); never calls `Replies::answer`.

## Follow-up chain (`followup.rs`)
- `resolve_followup_prompt`: keyword rules (`จะรายงานผลเมื่อ`, `ยังไม่ได้ผล`, `เอาต่อไหม`) first,
  else the waiting regex gives `NUDGE`. `followup_source` blanks an answer that offers options.
- Delay 120 s, 240 s, 480 s (`followup_delay`); max 3 rounds (`FOLLOWUP_MAX`), then `CHAIN_DONE`.
- `AUTO_FOLLOWUP` (example `false`, owner 2026-10-26): `false` = no card, no chain, no `CHAIN_DONE`
  (`RunBackend::auto_followup` = `Backends::auto_followup`; INFO `job: follow-up skipped` reason
  `AUTO_FOLLOWUP off`); continue mode still runs. Test `jobs::auto_followup_off_offers_no_chain`
  (red: card sent), smoke S5.41 `smoke_auto_followup`.
- Card "🔄 Auto follow-up" with countdown; buttons `saengharness:autofollow:check:<n>` /
  `cancel:<n>` (`parse_click`). Check fires now, cancel closes the card.
- A new chain replaces the old card (`REPLACED`); owner message cancels (`owner_spoke`); job
  running when the timer fires: `SKIP_RUNNING`; thread closed: `THREAD_CLOSED`.
- Error answer: no chain.
- Owner mention ([out](out.md#owner-mention-owner-2026-11-01-no-new-key-discord_owner_id-only)): `say_notify` posts the notice with `notify`: watchdog trip, `chain_done`, `continue_error`, `continue_paused`, `!continue` rounds used up, goal loop paused / cap. The gate card / gate notice never pings (the answer above it did; [out](out.md#owner-mention-owner-2026-11-01-no-new-key-discord_owner_id-only)). The answer's chunk 0 pings via `send_job_result`. `say` (sent-file failures, skip notices) never pings.

## Continue mode
- `continue_on(cid, n)`: after each successful answer send `NUDGE` until n rounds run out.
- Pauses on `asks_owner` (closing question, options, ask in last 2 lines): `CONTINUE_PAUSED`.
  An `ask_user` card pauses it too. Error answer: `CONTINUE_ERROR`. Owner message ends it.
- One turn per finish ([next-turn](next-turn.md), 2026-11-23): goal > auto > continue > chain.
  The chain is no longer offered while continue wins. A round
  is spent only on a turn continue won.

## Pending recovery (`recovery.rs`)
- Marker written at job start (`pid`/`cli_image` None); `Backends` fills them on spawn
  (`Pending::update_pid(job, pid, expected_child_image(exe))`;
  see [runner](runner.md#backends)).
- `recover_pending` at READY, per marker (empty job id / channel skipped; job id in the running
  map skipped: the consumer starts before READY): pid still alive as
  `cli_image`: poll every `RECOVERY_POLL`, `watch::Recovery` trip kills the tree; once dead read
  stdout/stderr files, `recovery_result(backend, out, err)` (claude / agy parsers, else raw;
  both empty: `RECOVERY_EMPTY`), ⏳ off + ✅/❌ on `message_id`, result posted unless the
  channel is gone, transcript appended, marker deleted.

## Log lines
Convention: [logging](logging.md#agent-log-convention-owner-2026-10-22). `jobs.rs` unless noted.
- INFO `job: queued` job, channel, attempt: `Jobs::start` spawned the job task.
- INFO `job: material stashed` message, count, forwarded: attachments kept for the job.
- INFO `job: material read` channel, count, forwarded, len: attachment text read into the prompt.
- INFO `thread-name: noted` channel, name: thread name cached for backend binding.
- INFO `job: backend resolved` channel, backend, reason (`thread name` | `stored`).
- INFO `job: repo bound` job, channel, path: folder job; pending repo saved.
- WARN `job: session dir not prepared` job, channel, error: attachments go to the plain dir.
- INFO `job: start` job, channel, backend, attempt, new_thread, nudge, len, preview.
- WARN `job: connecting card not sent` job, channel, error: no progress card this job.
- INFO `job: pending marker written` / WARN `job: pending marker not written` job, channel, error:
  not written = a restart cannot recover the job.
- INFO `job: phase` job, phase (`prepare` | `prime` | `backend` | `deliver`), backend.
- INFO/WARN `job: prime new thread` channel, backend, outcome (`skipped` | `ok` | `error`), len,
  preview, error, reason.
- INFO `job: new-thread rules folded into first turn` job, backend, folded (bool). WARN
  `job: rules fold task failed` job, error: first turn goes without rules.
- WARN `job: backend task failed` job, error: `spawn_blocking` join failed (panic logged apart).
- INFO `job: backend result` job, channel, backend, ms, outcome (`ok` | `error` | `killed`), len,
  preview.
- INFO `transcript: appended` job, channel, len / WARN `transcript: append skipped` job, channel,
  reason (`error result` | `empty prompt`). Recovery emits both too.
- INFO `job: pending marker dropped` / WARN `job: pending marker not dropped` job, error.
- INFO `job: answer body dropped` job, reason: streamed narration already equals the answer.
- INFO `llm-feedback: turn` job, channel, backend, items, new, total, len, outcome (`stored` | `count failed` | `not stored` | `empty`): a feedback turn's block was handled (module `llm_feedback`, [llm-feedback](llm-feedback.md)); WARN `feedback: malformed block` job, channel, backend, reason, len when a feedback tag was present but unreadable, and `llm-feedback: not stored` / `count failed` on a store error.
- INFO `job: answer delivered` job, channel, len, count (= unsent chunks).
- WARN `job: unsent answer queued` job, count: send failed, outbox retries.
- ERROR `job: unsent answer not queued` job, error: answer lost (outbox write failed).
- WARN `job: watchdog trip` job, backend, trip.
- INFO `job: follow-up chips` job, count / WARN `job: follow-up chips not sent` job, error.
- INFO `job: ask card` job, count / WARN `job: ask card not sent` job, error; INFO `job: follow-up chips dropped` (ask card wins).
- INFO `job: done` job, channel, ms, outcome (`ok` | `error` | `skipped`), reason: job end;
  `skipped` = empty prompt, or thread closed before start or before delivery.
- INFO `job: closed-thread leftovers dropped` job, asks, chips, trip: thread closed before
  delivery; the ask/chip stash and watchdog trip are taken and dropped, so a
  reopened thread's next turn never posts this turn's cards. Test `jobs::a_thread_closed_mid_turn_drops_the_stashed_cards`, smoke S5.38.
- WARN `job: channel state unknown` channel, error: lookup failed, treated as available.
- WARN `job: notice not sent` channel, error.
- WARN `job: reaction not set` channel, emoji, on, error.
- INFO `thread-name: sync` channel, backend, renamed; outcome `skipped` = no name known.
- INFO `thread-name: session pin written` channel, backend, path / WARN `thread-name: session pin
  not written` channel, path, error.
- INFO `job: after-turn skipped` channel, continuing, reason: error result stops chain + continue.
- INFO `job: follow-up offered` channel, attempt / `job: follow-up chain done` attempt, reason.
- INFO `job: follow-up timer started` channel, attempt, ms / WARN `job: follow-up card not sent`.
- INFO `job: follow-up click` channel, attempt, check / WARN `job: follow-up click not
  acknowledged` error.
- INFO `job: follow-up run` channel, attempt, clicked.
- INFO `job: follow-up skipped` channel, attempt, reason (chain gone or replaced, thread closed,
  a job is running); WARN when the click has no channel.
- INFO `job: follow-up cancelled` channel, attempt, reason (owner spoke, cancel button, caller).
- INFO `job: continue on` channel, count / `job: continue take` channel, outcome.
- INFO `job: continue paused` (reply asks the owner) / `job: continue skipped` (mode off) /
  `job: continue done` count / `job: continue nudge`.
- Recovery: INFO `job: recovery start` count, `job: recovery wait` job, channel, backend, pid,
  `job: recovery skipped` reason, `job: recovery done` count, `job: recovered` job, channel,
  outcome (`ok` | `error` | `skipped`), len, preview. WARN `job: recovery marker dropped`,
  `job: recovery task failed`, `job: recovery watchdog kill` pid, reason, `job: recovery kill not
  confirmed`, `job: recovery kill task failed`, `job: recovery connecting card not deleted`,
  `job: recovery output not removed` path.
- Kill (`kill_job.rs`): INFO `job: kill requested` count, cancelled; WARN `job: kill target
  skipped` job, reason no pid yet; INFO `job: kill done` outcome skipped; INFO/WARN `job: kill
  tree` job, pid, outcome (`killed` | `leftover`); INFO `job: owner kill result` job, outcome
  (`answer_kept` | `killed`); ERROR `job: kill task failed` error.
- WARN `job: session-limit notify lost` job, error, reason: blocking task failed (JoinError); session-limit not told of the result.
- WARN `job: turn end not recorded` job, channel, error, reason: blocking task failed; `record_turn_end` did not run.
- WARN `job: settle lost` job, channel, error, reason: blocking task failed; post-turn settle did not run.
- WARN `job: session-limit offer lost` job, channel, error, reason: blocking task failed; no limit picker offered.

## Tests
- New thread (M3): `jobs.rs` `a_new_thread_is_primed_then_its_first_turn_ends_with_the_language_anchor`
  (red: `left: 1 right: 2` calls), `a_new_thread_without_sections_skips_the_prime_but_keeps_the_anchor`
  (red: `left: ["hi"]`), `an_old_thread_is_neither_primed_nor_anchored`,
  `a_new_harness_thread_folds_the_rules_into_its_first_turn_without_a_prime_call`
  (red: `left: 2 right: 1` calls); smoke `tests/smoke_harness_new_thread.rs`;
  `tests/reply_language.rs` (9; red: E0432).
- `crates/bot/tests/jobs.rs` (30): pure rules (durations, follow-up prompt, options,
  delays, clicks, recovery parse) + consumer through a `Recorder` wrapper on the fake Discord
  and a scripted `FakeBackend` (reactions, error path, one turn per channel, thread binding,
  forwarded text, empty prompt, closed thread, nudge at 120 s, cancel, 3-round stop, continue
  count/pause, owner cancel, recovery, chain under continue, 💀 on ⏳, `clear_sends_nothing_to_the_backend`
  (owner 2026-11-18; the re-prime tests went with the re-prime), carryover mute per repo,
  `recovery_skips_the_marker_of_a_job_still_running` (red: `left: 1 right: 0`)). Red seen:
  stubs (`!dir.join(AGY_CONVERSATION_FILE).exists()`, `mute_carryover("C:/repo")` false,
  re-prime timeout), chain test no "Auto follow-up"; 💀 test passed first (code came first).
- `crates/bot/tests/lifecycle.rs`: `ready_recovers_pending_jobs`,
  `an_owner_message_runs_on_the_wired_backend`.
- Red: by mutation (lock removed: peak 2; ⏳-off removed; no decrement; recovery transcript
  off; delay shifted). The code came before these tests.

## Skips
- M4: `kill_job` / `update_pid` in the marker, gate + ask events, badges, session_limit,
  carry-over briefs (only the mute flag is stored).
- Repo requirement per job; backoff. `cancel_pending` cancels the thread's post-turn
  background check only (reply `` `job` (background check)``).
- `RestartOps::kill_children`, GateState.
- `ponytail:` material stash is a map never pruned for messages that never run; upgrade: TTL
  sweep.
- M5-M6 features.

## New-thread prime hang (2026-10-29)
- Symptom: jobs `15863ac1`, `6c77719c` on harness (GLM-5.3-Flash) never got a reply; thread
  "stuck". `diag job` showed the prime run going 8+ min (stdout 862 KB, 13,897 reasoning
  chunks) and 144 s then `ask_user`.
- Root cause (confirmed): the separate prime (`prime_new_thread`, "Reply briefly to
  acknowledge, don't do anything else") carried the repo's recent-context memory block; the
  model resumed that old work (git log, read_files, python pefile) instead of acknowledging.
  The prime has no job id: no watchdog, no progress card, and it holds `channel_lock`.
- Fix: `jobs.rs` skips `prime_new_thread` for `HARNESS`; rules ride the first turn via
  `clear::folded_rules_text` ("context, not a task"). Other backends unchanged.
- Lesson: never send an unwatched backend run a prompt that a model can read as a task; any
  run that may call tools needs a job id (watchdog + progress).
