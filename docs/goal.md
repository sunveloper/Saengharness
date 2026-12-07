# Repo goal (M6.3, card M6.4, loop 2026-10-28)

Repo goal: ONE durable goal per repo, kept by the bot, rebuilt into
every turn's prompt from the store, never from model memory.

## Where
- `crates/bot/src/goal.rs`: `Goals` (own `Mutex<Connection>` on `Paths::db`, bot migrations),
  `Goal`, `Item`, `CardRef`, `Status`, `GoalEvent`/`EventKind`, `Sibling`, free fns `goal_block`,
  `goal_notice`, consts `GOAL_MARKER`, `GOAL_CONTRACT`, caps.
- `crates/bot/src/goal_ui.rs`: the card (`card`, `card_embed`, `card_components`, `click`,
  `post_card`, `repo_slug`, `KIND = "goal"`). Click route: `router.rs` arm
  `Some(goal_ui::KIND)` -> `router/clicks.rs::goal` (owner guard = the router's).
- Wiring: `Goals::open` in `lifecycle/wiring.rs` (`Backends::with_goals`; open error = WARN
  `goal: disabled`, feature off), handed to the `Router` in `lifecycle.rs`; turn hooks in
  `jobs.rs` via `RunBackend::goals()`.
- Repo key: the caller resolves it with `bot::memory_ui::project_of(repo_path)`; `None` / `""` = no repo: nothing stored, nothing injected.
- Tests: `crates/bot/tests/goal.rs` (store), `crates/bot/tests/goal_marker.rs` (marker, block,
  inject, sub-goal, notice), `crates/bot/tests/goal_ui.rs` (card, clicks, post/edit, one
  resolver), `crates/bot/tests/jobs.rs` (`the_goal_block_and_contracts_ride_the_prompt_inside_a_repo_only`,
  `a_goal_marker_is_applied_stripped_and_carded`), `crates/bot/tests/router.rs`
  (`a_goal_card_click_reaches_the_store_owner_only_and_repaints_the_card`).
  Run: `cargo test -p bot --test all -- goal:: goal_marker:: goal_ui::`.
- Smoke S6.10: `tests/smoke_goal.rs` (real git repo + SQLite file, no Discord).
  Run: `cargo test --test all smoke_goal:: -- --ignored --nocapture`.
- Smoke S6.2: `tests/smoke_goal_card.rs`: `goal_card_clicks_drive_the_store_and_the_next_prompt`
  (git + SQLite, no Discord) and `goal_card_posts_ticks_and_edits_in_discord` (test channel via
  `.dev/config.toml`). Run: `cargo test --test all smoke_goal_card:: -- --ignored --nocapture`.

## Turn pipeline (`jobs.rs`)
- Pre-turn, after the memory suffix: repo key = `project_of(load_pending_repo(channel))`;
  siblings = open gates (`gate::gates_block(key, channel)` + `GATE_CONTRACT`, only with a key)
  and preferences (`preference::prefs_block(key, channel, now)`, cap 1200, + `PREF_CONTRACT`);
  prompt = prompt + `\n\n` + `Goals::turn_blocks(key, channel, gates, prefs)` (= `inject_blocks`
  over those siblings): goal block, gates block, prefs block, `GOAL_CONTRACT` (open goal only),
  `GATE_CONTRACT`, `PREF_CONTRACT`, joined `\n\n`. Runs in `spawn_blocking`. `Goals::turn_parts` /
  `inject_parts` return it as `(state, contracts)`; the contracts are its suffix. The backends
  rebuild the contracts part (`Backends::turn_inject_blocks`, `goal_contracts`) to stub only it on
  a resumed session that got it unchanged; the goal / gates / prefs state goes every turn
  ([claude](claude.md) step 6, [runner](runner.md) Anvil inject dedupe).
  No repo: nothing goal-related is added.
- Post-turn, before the gate markers: `apply_markers(reply, key, channel)` when the reply holds
  `SAENGHARNESS_GOAL` and is not an error result; lines stripped from what Discord shows.
- After the reply + follow-up chips: an event posts/repaints the card (`goal_ui::post_card`);
  card not shown = `goal_notice` text sent instead (ERROR log if that fails too).
- Claude `--resume` inject dedupe (inject hash/stub) not done.

## Card (`goal_ui.rs`)
- Every render reads `Goals::get`, the same resolver the inject block reads; `read()` settles
  status on read (a confirmed goal whose items are all met reads `done` even if the stored
  status says `active`). Guard test: `card_and_inject_block_agree_when_stored_and_resolved_status_differ`.
- Embed: title `🎯 Repo goal`; colour gold proposed / green active / blurple done / dark grey
  gone; description = objective; fields `สถานะ` (`🟡 รอยืนยัน` / `🟢 active` / `✅ เสร็จครบ`),
  `ขอบเขต (ห้ามแตะ)`, `Acceptance (m/n)` lines ``☑|☐ `a1` text``; Thai footer. Gone goal:
  `ไม่มี goal แล้ว (ถูกทิ้ง)`, no components.
- Components: row 1 confirm (`ยืนยัน goal`, proposals only) + discard (`ทิ้ง goal`); row 2 tick
  select (only with items; min 0, max = item count, default = met; label cut at Discord's 100).
- Custom id `saengharness:goal:<confirm|discard|tick>:<repo_slug(key)>`, stateless: routes after a
  restart for any stored repo (`repo_keys` scan); no boot registration needed. `repo_slug` =
  (fold runs outside `[a-z0-9._-]` to `-`, trim, 60 chars, `-` + 8 hex
  of sha1(lowered key)).
- Click: confirm = `activate`; discard = `clear(key, "discarded")` (archived to history); tick =
  select values become exactly the met set. Store error = `❌ {e}` message, card still repainted.
- `post_card(goals, out, channel, key)`: edits the stored card when it is in this channel; edit
  failure (deleted) or a card in another thread = new card here + `set_card_ref`. `false` = no
  goal or send failed.
- Not ephemeral, `DeleteButton::Never`; not recorded in the `cards` table.

## Store (SQLite, `goal::SCHEMA`, last step of `bot::MIGRATIONS`)
- `goal`: one row per `repo_key`; `status` = `proposed|active|done`; `card_channel`/
  `card_message` = the card; `updated_at` unix s.
- `goal.loop` (0/1), `goal.continuations` (turns chained so far), `goal.loop_cap` (the cap this
  loop was started with) ride the same row (`goal::LOOP_SCHEMA`, appended to `MIGRATIONS` as an
  `ALTER TABLE` step so an older `bot.db` keeps its rows).
- `goal_items`: `(repo_key, id)` PK, `pos` order, `met`, `met_at` (unix s, set on tick, cleared
  on untick).
- `goal_history`: archived goals as JSON (`reason` `replaced` | caller's clear reason).
- Every read-modify-write = one `common::store::write` IMMEDIATE transaction under the mutex.
- Unknown `status` in a row: WARN, goal reads as `None`. Unparsable history row: WARN, skipped.

## Rules
- Caps: objective 500, boundary 500, item 300 chars, 12 items; text trimmed, cut, trimmed.
- `propose`: empty key / objective = `GoalError::Invalid`; blank items dropped; ids `a1..`;
  status `proposed`; the old goal is archived (`replaced`) and its card ref carried over.
- `activate`: `proposed` to `active` (or `done` when every item is already met).
- Status settles after each change: a proposal stays proposed; else `done` iff items non-empty
  and all met.
- `append_acceptance`: `None` when blank, at 12 items, or no goal; id = `a{max+1}`.
- `set_met`: unknown ids ignored.
- `clear(reason)`: archive + delete; `false` when no goal.

## Loop (Antigravity `/goal` port, owner 2026-10-28)
- The IDE half, not built on 2026-10-27 (a `goal_stop` hook that blocks the agent's stop while
  the goal is incomplete) now lives here. RE detail: [spikes](spikes.md#s9-antigravity-ide-goal-re-study-2026-10-27).
- State: `loop_on` + `continuations` + `loop_cap` (`LOOP_SCHEMA`), `loop_errors` +
  `loop_until` (`RETRY_SCHEMA`, owner 2026-11-14) and `loop_started` (`STARTED_SCHEMA`, owner
  2026-11-15; unix s, 0 = a loop started before the step) on the goal row. Durable, so a restart
  keeps the counts; `read` forces `loop_on` off when the resolved status is `done`.
- Unattended (owner 2026-11-14: the loop used to stop after a turn or two): both prompts tell the
  backend the owner is away — no design/plan approval in chat, pick the reasonable option, ask
  only with a `SAENGHARNESS_GATE` line. Pause = an `ask_user` card or an open gate only; the reply's
  wording (`followup::asks_owner`, a trailing `?`) no longer pauses the loop (it still stops
  `!continue`).
- Start: the card's confirm press (`goal_ui::click` = activate + `start_loop`) returns the first
  turn text ([`GOAL_START_PROMPT`]); `router/clicks.rs::goal` and `!goal go` (its command-line
  twin) both call `goal_ui::first_turn(jobs, goals, out, channel, key)` — one transport since
  ROADMAP §5.2 (2026-11-22): `goal_ui::start_turn` = `Job::synthetic` + `JobControl::start_watched`
  (the router gets the job side via `Router::with_jobs`); before, the click sent a dispatcher `Turn`. A proposal never loops; nor does a goal without
  acceptance items (`start_loop` = `None`; the card click and `!goal go` answer
  [`loop_needs_items_text`]: add items with `!goal add <item>`). `start_loop` sets
  `loop_started = now`, `loop_until = now + SAENGHARNESS_GOAL_MAX_HOURS` and clears both counts.
- Dropped first turn (ROADMAP §2 P1, 2026-11-22): no job side (`None`) or `start_watched` =
  `None` → `first_turn` calls `goal_ui::start_dropped` (= `stop_loop` + notice `⚠️ เริ่ม turn แรกของ
  goal ไม่ได้ …`), repaints the card (`⏹ ปิดอยู่`) and returns the notice the caller posts. Neither
  path runs `owner_spoke` (that runs only for an owner `Input::Message`).
- Chain: `jobs.rs::advance_goal` after a finished turn. `goal::loop_step(goal)` = `Continue` only
  when the status is active, items are open, the loop is on, `continuations < loop_cap` and
  `loop_until` has not passed; otherwise `Stop`.
  - `Continue`: `bump_continuation` then a bot-typed turn with [`GOAL_LOOP_PROMPT`] (the sentinel:
    "You are still working toward the user's goal. Do not stop until the task is fully complete."
    plus the stop hook's 5-step verify checklist verbatim, owner 2026-11-15: re-read the request;
    map every deliverable to evidence; check actual output; wanting to be done is not done;
    unfinished or unverified = keep going). The goal block rides in behind it as on any turn. Resets
    `loop_errors`; drops a pending retry task (`Lounge::delete_once`). Skipped (log `goal: loop
    chain skipped`) when another job already waits in the thread (`queued_behind`): that turn's
    end re-enters the loop, so two chains never stack. Checked before `count_turn`, so a skipped
    finish counts no stall (ROADMAP §5.1 D2, 2026-11-23). The goal outranks `!auto`, `!continue`
    and the chain ([next-turn](next-turn.md)).
  - Chips (owner 2026-11-23, ROADMAP §5.1 option A): the finished turn's follow-up chips ride the
    loop prompt through the builder `!auto` uses, `auto_chip::next_prompt(GOAL_LOOP_PROMPT, chips,
    ledger)` = the prompt, a blank line, `auto_chip::GOAL_CHIPS_HEAD`, the numbered allowed chips, a
    blank line and the [ledger block](auto-chip.md#ledger-block) (ROADMAP4 M3, 2026-11-24: the
    thread's `!auto` ledger, if any, under "Already offered …" + the document-then-drop rule; the
    goal loop writes no ledger of its own); none allowed = the prompt alone; the output-schema
    block follows. The forbidden ones
    (commit/merge/push/PR/test/coverage, `auto_chip::forbidden`) post on their own chip card
    (`auto_chip::held_back`), the allowed ones leave the card (`job: follow-up chips dropped`,
    reason `the goal loop's next turn carries them`). A retry task (`create_retry`) carries no
    chips. Cap, stall and deadline stay the goal's own.
  - Pause (loop stays on): the turn left an `ask_user` card or an open `SAENGHARNESS_GATE` — the
    answer starts its own turn, whose end re-enters the loop; posts [`loop_paused_text`].
  - Stop: every item met (card reads ✅, nothing chained, no message), the cap is spent
    (`stop_loop` + [`loop_cap_text`]), the deadline passed (`stop_loop` + [`loop_time_text`]) or
    the token cap is spent ([below](#token-cap-roadmap-2-2026-11-23), [`loop_tokens_text`]).
  - Error turn (`jobs.rs::retry_goal`, owner 2026-11-14): `loop_error` counts it; at
    `LOOP_ERROR_MAX` (5) in a row `stop_loop` + [`loop_errors_text`]; else a one-shot ARMED task
    (`Lounge::create_retry`, prompt [`GOAL_LOOP_PROMPT`], no confirm card, listed by `!wakeup`)
    after `retry_delay`: a reset time parsed from the error (`quota::parse_reset_time`, e.g.
    Claude's "resets 3am") + 60 s, else 2/4/8/16 min, max 30 min; posts [`loop_retry_text`].
    The scheduler (`scheduler::run_due`, 30 s tick) fires it, so it survives a restart. No retry
    after an owner kill, or while the session-limit picker holds an offer for the thread (its
    own "continue" turn re-enters the loop). No lounge store: WARN, the next turn re-enters.
  - `!goal stop` / `!goal clear` delete the thread's pending retry (`drop_goal_retries`).
  - Scope: the goal is per repo, one loop per goal, owned by ONE thread
    ([below](#restart-and-thread-ownership-roadmap-2-2026-11-23)); `!goal stop` is repo-wide.
- Settings: `SAENGHARNESS_GOAL_CONTINUATIONS` (default 0, clamp 0..=10000; was 10000 then 200 / 2000
  until 2026-11-24, 30 / 500 before 2026-11-14) and
  `SAENGHARNESS_GOAL_MAX_HOURS` (default 0, was 72 then 12 until 2026-11-24; clamp 0..=168, `Goals::with_loop_hours`).
  0 = unlimited (owner 2026-11-24): `loop_cap` 0 = no turn cap (`Goal::cap_spent` never true),
  hours 0 = `loop_until` 0 = no deadline (`timed_out` never true, the watchdog keeps the long cap).
  Renderers read the cap through `Goal::cap_text` (`∞` for 0: the per-turn block's `continuation n of ∞`,
  the card / `!goal` 🔁 `n/∞`). Read at
  store open (`Goals::open_with`, called by `wiring.rs`; test
  `goal::a_loop_on_the_shipped_defaults_runs_unlimited`, smoke S6.33) and written onto the row by `start_loop`, so an active loop keeps the
  limits it was started with ([config](config.md#goal-loop-settings-botgoal-read-at-store-open-in-lifecyclewiringrs)).
- Renderers: `goal_block` prints `Loop: ON — continuation n of cap` / `Loop: off`;
  `goal_ui::loop_label` prints the Thai twin on the card and in the `!goal` reply. One resolver
  (`Goals::get`), one source (`loop_label` / the block line) — guard test
  `goal_ui::the_card_and_the_inject_block_read_the_same_loop_state`.
- Stop-hook values (Antigravity `goal_stop_hook.go` `Time spent so far: %s` / `Continuation
  #%d`, owner gate B 2026-11-15): while the loop is on, `goal_block` adds `Time spent so far:
  <h>h <m>m` (`time_spent` = `now - loop_started`, clamped at 0; no line when `loop_started` is
  0) and `Continuation: #<n>` under the `Loop:` line, so every chained turn (and any owner turn
  meanwhile) carries them. Elapsed is stored, not `loop_until - SAENGHARNESS_GOAL_MAX_HOURS`: the
  hours setting can change between start and a later turn (smallest correct option: one column).
  They live in the block, not in `GOAL_LOOP_PROMPT`: that constant is matched exactly by the
  retry rows (`Lounge::create_retry`); the long watchdog cap reads `Job.kind` (`TurnKind::GoalLoop`, [dispatch](dispatch.md)). No cancel line (the
  IDE's "To cancel, call ..."): a backend never changes a goal (owner 2026-10-29). Tests
  `goal_marker::the_loop_prompt_audits_deliverables_and_the_block_shows_time_and_continuation`,
  `jobs::a_goal_loop_chains_the_next_turn_and_stops_when_the_items_are_met`; smoke S6.18.
- Log lines: INFO `goal: loop started` (repo, cap), `goal: loop continuation` (count, cap),
  `goal: loop stopped` (repo; no reason field: the caller's own line names it, e.g. `goal: loop done`
  reason or `cmd: goal loop stopped` reason `no items left`), `goal: loop turn started`, `goal: loop done` (reason cap /
  time limit / errors in a row / no progress / token_cap); INFO `goal: loop paused` (channel, repo, asked_user, gate_open),
  `goal: loop chain skipped`, `goal: loop turn failed` (count, max), `goal: loop retry scheduled`
  (task, delay_s, reset_parsed, count), `goal: loop retry skipped` (reason), `goal: loop retry
  dropped`; ERROR `goal: loop retry not scheduled` (store error; WARN when no lounge store);
  WARN `goal: loop not counted`, `goal: loop not stopped`, `goal: loop retry not dropped`;
  INFO `router: goal confirmed, first turn`, `goal: turn queued` (channel, job, draft); WARN
  `goal: turn dropped` (channel, wired), `goal: first turn dropped, loop stopped`; ERROR
  `goal: first turn dropped, loop stop failed`, `goal: stop task failed`.

## Stall, progress and R6 (owner 2026-11-19)
- Structured output: when the thread has an output schema, the chained goal-loop prompt also
  carries the last turn's validated JSON ([output-schema](output-schema.md#goal-wiring)).
- Why: review of threads TH18 (done 7/7 in 3 turns), TH19 (grok,
  0/6 after 2 turns, each ending "next round I will..." on an emulator blocker: nothing stopped
  it short of the cap) and TH20 (deepseek, 1/7: `npm run test` blocked by R6 in
  the start turn; a drafted item about past commits could never be met). `goal_continuations`
  was 30 in the owner's `config.toml`.
- Progress: `SAENGHARNESS_GOAL {"progress": {"a2": "839/963"}}` = `Goals::set_progress` (string or
  number per id, cut at `PROGRESS_MAX_CHARS` 80, blank clears, unknown ids ignored; `None` when
  nothing changed). Column `goal_items.progress` (`PROGRESS_SCHEMA`); `edit_item` clears it.
  Event `Progress` (after `Drafted`, `Met`). Renderers: `goal_block` open item `- a2: text
  (progress: v)`; card + `!goal` reply share `goal_ui::item_line` (`— 📈 v`, open items only).
  Guard test `goal_marker::a_progress_marker_shows_in_the_block_the_card_and_the_reply`.
  `marker_feedback` counts a `progress` map as readable.
- Stall: `goal.loop_stall` (same step). `jobs.rs` sets `goal_moved` = this turn's goal event is
  `Met` (a tick that adds an item) or `Progress` (a value whose measure GREW — its first fraction `n/m` or `n of m` as a ratio, else its first
  `n%` as a ratio, else its first number;
  `goal::progress_advanced`; owner 2026-11-23: a reworded string, an equal/lower number or a
  number-less value is stored and shown but is event `Reported`, no movement); `advance_goal` then `Goals::count_turn(key, moved)` (0 on moved, else +1;
  active goal with open items only; ROADMAP §2 P3, 2026-11-23: only a loop turn counts, i.e.
  `Facts.loop_turn` = `jobs::is_loop_turn` (`TurnKind::GoalLoop`, or the scheduled retry: a `Bot`
  turn whose prompt is exactly `GOAL_LOOP_PROMPT`); an owner chat turn adds nothing, though its
  tick/progress still resets, test `jobs::an_owner_turn_adds_no_goal_loop_stall`) and
  `goal::stalled(goal, stall_turns)` stops the loop:
  `stop_loop` + card repaint + [`loop_stall_text`], INFO `goal: loop done` `reason=no progress`
  (`stall`, `max`). `start_loop` resets it. Setting `SAENGHARNESS_GOAL_STALL_TURNS` 3 (0 = off).
  Runs after the ask/gate pause check, before `loop_step`.
- Queued loop turn after a stop (ROADMAP §2 P3, 2026-11-23): a loop turn re-reads the loop once it
  holds the channel lock (`Jobs::goal_loop_on`); off (`!goal stop`, `!goal clear`, a stall) = no
  backend call, the connecting card and pending marker go, INFO `job: done` `outcome=skipped`
  `reason=goal loop stopped or cleared while the turn was queued`. Test
  `jobs::a_queued_goal_loop_turn_after_a_clear_does_not_run`.
- `!goal rm` of the last item while the loop runs (ROADMAP §2 P3, 2026-11-23): `stop_loop` + retry
  dropped, the reply adds [`loop_needs_items_text`] (INFO `cmd: goal loop stopped`
  `reason=no items left`; ERROR `cmd: goal loop not stopped`). Before, `loop_on` stayed set and the
  loop went silent (`loop_step` = `Stop` with no line). Test
  `commands::goal_rm_of_the_last_item_stops_the_loop_and_says_so`; smoke S6.30.
- R6 (owner gate A): a goal loop turn may run the full suite and builds.
  `Job.kind == TurnKind::GoalLoop` (`goal_ui::start_turn` for the start turn, `advance_goal` for each continuation; a draft turn is `Bot`; ROADMAP §5.2, was a prompt `contains` until 2026-11-23) → `jobs.rs`
  writes `rule_hook::write_context_with(.., allow_suite = true)` (INFO `rule hook: goal loop
  turn, full suite allowed`) and `rule_check::check_commands` passes the same flag, so neither
  the in-turn hook nor the post-turn notice flags R6; R4/R5 unchanged. Before this, R6 was lifted
  only by accident (the loop prompt says "test results, build logs", which `ASKED_SUITE`
  matches), never in the start turn. A context file without `allow_suite` keeps R6 on.
- Prompts: start + loop prompts and `GOAL_CONTRACT` ask for one evidence line per item before a
  `met` tick and state the full-suite approval; the loop prompt + contract describe `progress`;
  `GOAL_DRAFT_PROMPT` forbids items about existing commits, items that wait for the owner or need
  hardware/access the agent cannot drive, and prefers numbered items.
- `!goal go --cap N --hours H` (`goal::parse_go_args`, ints >= 0, 0 = unlimited, any order; bad arg =
  `goal_go_refused`, WARN `cmd: goal go refused`, nothing starts) → `Goals::start_loop_with(key,
  LoopLimits)` (clamped like the settings; `start_loop` = defaults). INFO `cmd: goal go` (cap,
  hours).
- Not done (owner 2026-11-19 analysis): a larger context for goal turns — `context_tokens` is the
  model's real window and rollover is 80% of it; the goal block is rebuilt every turn, so goal
  turns need no longer memory.
- Tests: `goal::the_stall_count_grows_on_idle_turns_and_resets_on_a_moved_one`,
  `goal::progress_is_stored_capped_and_cleared_by_an_edit`,
  `goal::a_loop_can_start_with_its_own_cap_and_hours`,
  `goal_marker::the_goal_prompts_ask_for_evidence_progress_and_reachable_items`,
  `jobs::a_goal_loop_without_progress_stops_after_the_stall_turns`,
  `commands::goal_go_starts_the_loop_and_goal_stop_ends_it` (`--cap`), common
  `rule_hook::allow_suite_lifts_r6_only`; smoke S6.22
  `smoke_goal::a_real_loop_turn_reports_progress_and_idle_turns_stall_the_loop`.

## Restart and thread ownership (ROADMAP §2, 2026-11-23)
- Owner column: `goal.loop_channel` (`LOOP_CHANNEL_SCHEMA`, last-but-one `MIGRATIONS` step at the
  time; NULL = unclaimed). Set by `Goals::set_loop_channel` in `goal_ui::first_turn` (`!goal go` and
  the confirm click share it) before the first turn is queued; `start_loop` clears it first. Kept
  after a stop so `!goal stop` / `!goal clear` can still drop the OWNER thread's retry task
  (`drop_goal_retries`: this channel + `loop_channel`).
- Only the owner thread drives: `Jobs::owns_goal_loop` (`Goals::claim_loop`) gates `advance_goal`
  and `retry_goal`; `propose` reads `Goal::loop_owned_by`. A foreign thread's finish starts
  nothing, spends no cap, counts no stall (INFO `goal: loop step skipped`, `reason=another thread
  owns the loop`). Old row (NULL, a loop started before the column): the FIRST thread that
  finishes a turn claims it. Chosen over "the card's thread" because that is what ran before.
- Boot pass: `Jobs::resume_goal_loops`, run by `lifecycle::on_ready` right after
  `recover_pending`. A loop left ON by a restart mid-turn used to sit idle (only a finishing turn
  chains). For each goal with the loop on and `loop_step == Continue` it picks the owner thread
  (`loop_channel`, else the card's thread, else `source_channel`) and starts one
  `Job::synthetic(.., GOAL_LOOP_PROMPT, GoalLoop)` after `bump_continuation`, with the notice
  `loop_resumed_text`. Skipped (INFO `goal: boot resume skipped`, `reason`): a job running or a
  pending marker in the thread (the recovery owns an interrupted turn; its finish re-enters the
  loop through `advance_goal`, so no double start), a scheduled loop retry, an open gate, a gone
  channel. INFO `goal: boot resume, loop turn started` / `goal: boot resume done` (count); ERROR
  `goal: boot resume failed`.
- Tests: `goal::a_loop_belongs_to_one_thread_and_an_unclaimed_one_goes_to_the_first_caller`,
  `jobs::only_the_thread_that_owns_the_goal_loop_chains_it`,
  `jobs::an_unclaimed_goal_loop_goes_to_the_first_thread_that_finishes`,
  `jobs::the_boot_pass_restarts_an_idle_goal_loop_once`,
  `jobs::the_boot_pass_skips_a_thread_with_a_pending_marker_or_a_scheduled_retry`,
  `commands::goal_stop_drops_the_retry_of_the_thread_that_owns_the_loop`,
  `goal::progress_counts_as_movement_only_when_its_number_grows`,
  `jobs::a_goal_loop_with_only_reworded_progress_still_stalls`; smokes S6.25, S6.26, S6.27, S6.28;
  `goal::progress_compares_the_fraction_or_percentage_not_the_first_number`.

## Token cap (ROADMAP §2, 2026-11-23)
- Source: the `turn_usage` ledger (`RunBackend::ledger` = `Backends::ledger`, [token-usage](token-usage.md));
  no new store. Spend = `goal::loop_tokens(rows, channel, loop_started)`: billed tokens (input +
  output + cache writes, cache reads free, the [budget](budget.md) unit) of the loop's thread's
  rows at or after `loop_started` (set by `start_loop`, so `!goal go` / the confirm click restart it).
- Check: `jobs.rs::advance_goal`, after the stall check, only when `loop_step == Continue`, the cap
  is > 0, `loop_started > 0` (a loop started before that column has no start: unchecked) and a
  ledger is wired. `goal::over_token_cap(tokens, cap)` (`>=`) → `stop_loop` + card repaint +
  [`loop_tokens_text`] (`⏹ … token cap (<tokens> / <cap>, goal_token_cap) …`), INFO `goal: loop
  done` `op=goal.loop reason=token_cap tokens cap since count`. Read task failed: WARN `goal: loop
  tokens not read`, chain continues. Checked after the turn, so the last turn may overshoot.
- Setting `SAENGHARNESS_GOAL_TOKEN_CAP` (`[saengharness] goal_token_cap`) 20000000, clamp
  0..=`TOKEN_CAP_MAX` (1e9), 0 = no cap (`Goals::with_token_cap`, read at store open). Default:
  ~100 loop turns at the ledger's 2026-11 p90 of ~230k billed tokens per turn. Not stored on the
  row: a changed setting applies to a running loop after restart. Not overridable by `!goal go`.
- Ownership: rows are counted for the thread that runs `advance_goal` (the owner thread, gated by
  `owns_goal_loop`); owner chat turns in that thread count too.
- Long watchdog cap (ROADMAP §2 mention): `watch_long_max_hours` 336 caps one goal-loop TURN
  ([watch](watch.md)); since 2026-11-24 that cap ends at the loop deadline too
  ([turn deadline cap](#turn-deadline-cap-owner-2026-11-24)).
- Tests: `goal::the_loop_token_count_reads_the_owner_threads_ledger_rows_since_the_start`,
  `jobs::a_goal_loop_stops_when_its_ledger_tokens_reach_the_cap`; smoke S6.29
  `smoke_goal_card::the_goal_loop_stops_at_its_ledger_token_cap`.

## Turn deadline cap (owner 2026-11-24)
- One goal-loop turn cannot outlive `loop_until`. `Backends::watch_limits(job_id, started)`
  (called by `spawn_watched` for every CLI run of the job) reads the job's `pending_jobs.kind`;
  for `TurnKind::GoalLoop` it reads the marker's thread (`Pending::channel`), the thread's repo
  goal and applies `goal::cap_turn_at_deadline`: `max_total_s` = min(long cap, `loop_until` -
  run start), floored at `goal::TURN_DEADLINE_FLOOR_S` (60 s; 0 would mean no cap). Unchanged:
  loop off, `loop_until` 0 (old row), deadline past the long cap, any other kind. Each run of a
  multi-run turn (handoff, idle retry) gets the time left at its own start. Boot recovery
  (`recover_one`) applies the same cap to a recovered `GoalLoop` pid. Silent/tool limits stay.
- Log: INFO `op=goal.turn_cap job channel repo loop_until remaining_s cap_s long_s floor_s`
  `goal: loop turn watchdog capped at the loop deadline` (only when the cap applies).
- On the trip the watchdog kills the turn like any total cap (`max_total` trip notice + repair
  card); the turn ends as an error result, so `retry_goal` runs: past the deadline it stops the
  loop with `loop_time_text` (INFO `goal: loop done reason="time limit after a failed turn"`)
  instead of counting an error and scheduling a retry. The same holds for any failed loop turn
  past the deadline. A turn that ends on its own before the trip but after the deadline is
  stopped by `advance_goal` as before.
- The scheduler's retry of a failed loop turn (owner 2026-11-24, gate A): it fires as a `Bot`
  job with the exact `GOAL_LOOP_PROMPT` (`card_job::start_watched`); `Jobs::start_with` passes
  every job through `jobs::as_loop_retry`, which relabels it `GoalLoop` (INFO
  `op=goal.retry_kind`), so its pending marker, watchdog cap at the deadline and full-suite
  approval match the loop's own turns. Other `Bot` prompts and owner turns keep their kind.
- Tests: `backends::a_goal_loop_turn_watchdog_ends_at_the_loop_deadline`,
  `jobs::a_failed_goal_loop_turn_past_its_deadline_stops_instead_of_retrying`,
  `jobs::a_scheduled_loop_retry_runs_as_a_goal_loop_turn`; smokes S6.34
  `smoke_goal_card::a_goal_loop_turn_is_killed_at_the_loop_deadline`, S6.35
  `smoke_goal_card::a_scheduled_loop_retry_is_killed_at_the_loop_deadline`.

## Marker `SAENGHARNESS_GOAL {json}`
- Every line containing the marker is removed from the reply (`clean` = rest joined, trimmed);
  text without the marker is returned untouched.
- Lines and payloads from `memory::curated::take_markers(.., MarkerAt::Anywhere)`; JSON parsed
  with `memory::curated::json_object_after` on each payload; garbage skipped.
- Only the owner sets a goal (owner 2026-10-29, gate B): `!goal set` (`Goals::propose`) is the
  one way in. A backend marker's `objective` / `boundary` are ignored (WARN
  `goal: backend goal ignored`, `channel`); the line is still stripped.
- Draft (owner 2026-11-18, gate E, relaxes 2026-10-29): `acceptance: [..]` on a PROPOSED goal =
  `Goals::draft_acceptance` — replaces the items (cleaned, 12 max, ids `a1..`), status stays
  proposed, event `drafted`; the owner edits and confirms. On an active/done goal or no goal:
  ignored (WARN `goal: draft ignored`). A blank list changes nothing. Before 2026-10-29 a
  backend objective proposed or extended the goal, which let a
  backend set goals unasked next to `!goal`.
- `met: [ids]` = `set_met(true)` (event `met`), also when the same marker holds an ignored objective.
- Event: `drafted` > `met`; it carries the goal re-read after the change. `EventKind::Proposed`/
  `Updated` remain for `goal_notice` (the `!goal set` card path).

## Inject
- `goal_block(&Goal)`: the ONE renderer of the per-turn block; `None` when done. Lines:
  header `[Repo goal — durable state kept by the bot, ...]`, `Status: PROPOSED — ...` or
  `Status: active`, `Objective:`, `Boundary:` (if set), `Open acceptance items:` + `- a2: text`
  (cut at 160 chars + `…`), `Met: a1, ...`. The card reads the same `Goals::get`.
- `inject_blocks(repo, siblings)`: `""` without repo; else goal block, sibling blocks,
  `GOAL_CONTRACT` (only with an open goal block: ticks need a goal), sibling contracts,
  non-empty, joined `\n\n`. `GOAL_CONTRACT` = `[Goal marker]`: the owner sets the goal with
  `!goal set`, never propose/change/extend it, tick verified items with `{"met": ["a1"]}`.
  A PROPOSED goal gets `GOAL_DRAFT_CONTRACT` instead (same `[Goal marker]` header, so the
  transcript strips it): only when asked, draft 3-8 items as `{"acceptance": [..]}`, never
  the objective/boundary.
- `maybe_inject(prompt, ...)` = prompt + blocks joined `\n\n`.
- All prompt text English; `goal_notice` (owner-facing) Thai.

## Log lines (`saengharness diag log`, grep `goal:`)
- INFO `goal: proposed` (repo, items, replaced), `goal: activated` (status), `goal: items set`
  (met, ids, status), `goal: cleared` (reason), `goal: marker applied` (kind), `goal: items
  drafted` (items), `goal: item removed` / `goal: item edited` (id), `goal: boundary set`
  (chars); `cmd: goal set` (repo, items, now), `cmd: goal edited` (op, count), `cmd: goal loop
  turn queued` (job, draft); WARN `goal: draft ignored` (items, reason), `cmd: goal write
  failed` (op, error).
- WARN `goal: marker ignored` (not JSON / store error; not JSON or no `met` list is also offered
  on the turn-end "fix markers" button, [marker feedback](harness.md#marker-feedback), owner
  2026-11-13; never on a goal-loop turn, [owner-pressed](prompt-injections.md#owner-pressed-never-automatic)),
  `goal: marker stripped, not applied`
  (no repo), `goal: item cap reached, append skipped`, `goal: stored row unreadable, no goal`,
  `goal: read failed, no goal`, `goal: history row skipped`, `goal: history unreadable`,
  `goal: repo keys unreadable`.
  `goal: history serialise failed` (repo, error; history row stored with an empty goal).

## Notes
- SQLite tables hold the goal and its history; `repo_slug` is kept only for card ids.
- Sibling blocks (gates, preferences) come in as `Sibling` args instead of imports; a sibling
  whose store is not wired sends neither block nor contract.
- Card footer (2026-11-18) lists the edit commands (`!goal edit|rm|add|boundary|draft`); it
  used to say "just say so in the chat", wrong since 2026-10-29.
- Card acceptance list split over extra fields (name `\u{200b}`) at line ends past 1024 chars.
- Log lines: INFO `goal: card sent` / `goal: card edited` / `goal: card click`; WARN
  `goal: card edit failed, reposting`, `goal: card not sent`; ERROR `goal: card ref not stored`.

## `!goal` command (owner 2026-10-27, design A)
- Where: `dispatch/commands.rs` `goal_cmd` + the `!goal` Word entry in `dispatch.rs` `COMMANDS`;
  wired in `lifecycle/wiring.rs` (`Commands.goals` =
  the same `Arc<Goals>` the turn hooks read). `None` = falls through like an unhandled command.
- `!goal` — the thread repo's goal as plain text via `goal_ui::reply_text` (no buttons, so the
  command never stacks a second goal card next to the stored one); `!goal set <text>` =
  `goal::parse_goal_set(text)` → `propose(key, objective, items, boundary, channel)` +
  `goal_ui::post_card` + one line. Parse (owner 2026-11-18, design A): the verb splits at the
  first whitespace, newline included; lines before the first bullet (`-` `*` `•` `1.` `2)` +
  space; `-v` is no bullet) join into the objective, each bullet is an item (an indented or later
  plain line continues it), `boundary:` / `ขอบเขต:` (any case) is the boundary. Validate
  (owner 2026-11-18): `goal::check_goal_set` refuses no objective (items only / blank), an
  objective/item/boundary over its char cap or more than `ACCEPTANCE_MAX_ITEMS` items before
  anything is stored; reply `goal_set_refused` = the problem + the format with an example (WARN
  `cmd: goal set refused` problem, chars). No items =
  the draft turn (`GOAL_DRAFT_PROMPT`, bot-typed `Job` via `goal_turn`; reply `goal_drafting`)
  — the backend's acceptance line lands as a draft (Marker above), the card repaints from the
  `drafted` event. `!goal set! <text>` = set + `goal_go` (confirm + loop at once).
  `!goal draft` = the draft turn again (proposal only; confirmed = `goal_draft_confirmed`).
  `!goal edit <id> <text>` (`edit_item`: unticks it), `!goal rm <id>` (`remove_item`: other ids
  kept, new ids max + 1), `!goal boundary <text>` (`set_boundary`, blank clears). Replies (owner
  2026-11-18, design C): set/add/edit/rm/boundary repaint the card and say one line
  (`goal_edited`); card not posted = that line + full `reply_text` (WARN `cmd: goal card not
  posted, full text sent`). Refused edit: no goal = `goal_none`, add = `goal_add_refused`, else
  `goal_edit_refused` (INFO `cmd: goal edit refused`). `!goal go` = activate (when still proposed) +
  `start_loop` + card + the resolver reply + the loop's first turn (`goal_ui::first_turn`, a
  `Job::synthetic` started through `JobControl::start_watched`, not `!continue`'s plain `start`: a dropped
  first turn is seen and stops the loop), or [`loop_needs_items_text`] + card when the goal has no items;
  `!goal add <item>` = `append_acceptance` (owner-only, like `set`; refused when blank, at 12
  items or with no goal) + card + reply; `!goal stop` = `stop_loop` (the goal stays) + retry
  dropped + card + reply; `!goal clear` = retry dropped + `clear(key, "cleared by !goal")`; any
  other verb = usage text.
- Repo key: `memory_ui::project_of(jobs.repo(channel))` (the `!memory` pattern); no repo =
  refusal, no goal = a set hint. Owner-facing strings go through `t!`.
- Reply and card both render `Goals::get` — the resolver that settles status on read; guard test
  `commands::goal_reply_and_card_agree_when_stored_and_resolved_status_differ`.
- Tests: `commands::goal_set_shows_the_proposal_posts_the_card_and_clear_archives`,
  `commands::goal_set_reads_items_and_boundary_from_one_message`,
  `commands::goal_set_without_items_queues_a_draft_turn`, `commands::goal_set_bang_starts_the_loop_at_once`,
  `commands::goal_items_and_boundary_are_edited_by_command`,
  `goal::one_set_message_carries_objective_items_and_boundary`,
  `goal::a_draft_replaces_the_items_of_a_proposal_only`,
  `goal::items_and_the_boundary_can_be_edited_and_removed`,
  `goal_marker::a_backend_drafts_items_of_a_proposal_and_nothing_else`,
  `goal_marker::only_a_proposal_gets_the_draft_contract`; smoke S6.21
  `smoke_goal::a_backend_drafts_the_items_and_the_owner_edits_and_confirms` (real DeepSeek draft
  turn);
  `commands::goal_go_starts_the_loop_and_goal_stop_ends_it`,
  `commands::goal_without_a_repo_refuses_and_bad_verbs_get_the_usage`; smoke S6.17
  `smoke_goal::the_goal_command_flow_proposes_shows_and_clears_on_a_real_repo` (real git +
  SQLite; the Discord-side dispatcher wiring is unit-tested only — list as unverified there).
  Loop: `goal::the_loop_starts_only_on_a_confirmed_goal_and_counts_its_turns`,
  `goal::a_looping_goal_caps_at_the_cap_it_started_with`,
  `goal::loop_step_continues_only_while_items_are_open`,
  `goal_ui::confirm_starts_the_loop_and_returns_the_first_turn`,
  `jobs::a_goal_loop_chains_the_next_turn_and_stops_when_the_items_are_met`,
  `jobs::a_goal_loop_pauses_when_the_turn_asks_the_owner`,
  `jobs::a_goal_loop_keeps_going_past_a_question_in_the_reply_text`,
  `jobs::a_failed_goal_loop_turn_schedules_a_retry_and_the_fifth_stops_the_loop`,
  `jobs::a_chained_goal_turn_drops_the_pending_retry`, `jobs::a_goal_loop_past_its_time_limit_stops`,
  `goal::a_started_loop_carries_its_deadline_and_stops_chaining_past_it`,
  `goal::failed_loop_turns_are_counted_and_a_chained_turn_resets_the_count`,
  `goal::a_failed_turn_waits_for_the_limit_reset_or_backs_off`,
  `goal_ui::confirming_a_goal_without_items_starts_no_loop_and_says_how_to_add_them`,
  `jobs::a_goal_loop_stops_at_its_cap`, router
  `a_goal_card_click_reaches_the_store_owner_only_and_repaints_the_card` (the confirm turn);
  smoke S6.18 `smoke_goal::the_goal_loop_chains_turns_and_survives_a_restart`; smoke S6.20
  `smoke_goal::an_unattended_loop_retries_through_the_scheduler_after_a_restart`.
- Antigravity `/goal` (RE study 2026-10-27, [spikes](spikes.md)): two halves — the `goal`
  state/slash command and a `goal_stop` stop-hook ("Goal Verification") that keeps the agent
  working while the goal is incomplete. The first half shipped as design A on 2026-10-27; the
  stop-hook half is the loop above (owner 2026-10-28, option A).
