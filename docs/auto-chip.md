# auto-chip — `!auto`, the unattended follow-up loop

Owner decision 2026-11-22: one command turns a thread's follow-up chip card into an unattended
loop. After every finished turn the chips that name no commit/merge/push/test/coverage work go out
as **one** next turn — the card's own multi-select prompt (`cards::multi_prompt`, so the model
ranks them and decides the order in that turn), or the single chip verbatim, exactly as one pick
does. When every chip left is one of those the loop stops and the card goes to the owner, who
decides. Capped like the goal loop (owner 2026-11-23): 10000 turns / 72 h per chain ([Caps](#caps)). Nothing
runs while the mode is off, and nothing is scheduled for a channel other than the one the command
was typed in.

- Where: `crates/bot/src/auto_chip.rs` (regex, `decide`, store, every text). Seams: `jobs.rs`
  (the chip seam at delivery, `JobControl::auto_chip_get` / `auto_chip_set`, `owner_spoke`,
  `clear_reset`), `dispatch.rs` (the command word), `dispatch/commands.rs`
  (`Dispatcher::auto_toggle`), `lib.rs` (`MIGRATIONS` step). Doc index: [README](../README.md).

## Command
`!auto` toggles and answers the state it is in now; `!auto on` / `!auto off` set it. Any other
argument gets `auto_chip::usage()`. A thread whose bot.db cannot hold the state answers
`auto_chip::no_db()` and changes nothing. The command reads `auto_chip::state` (`Result`): a read
error is not "off" — bare `!auto` posts `auto_chip::read_failed(cause)` and changes nothing
(ERROR `cmd: auto state not read`; ROADMAP §3 P3, 2026-11-23, before it toggled the loop on
blindly); `!auto on` / `off` need no read and still set it (WARN `cmd: auto state not read,
explicit set`). The state is per thread and survives a restart.

## State (`auto_chip` table, bot.db)
`channel_id INTEGER PRIMARY KEY, enabled INTEGER, reminded INTEGER`, plus `turns INTEGER`,
`started INTEGER` (unix s of the chain's first auto turn, 0 = none; `auto_chip::LIMIT_SCHEMA`).
- `chain(conn, cid) -> Option<Chain{reminded, turns, started}>` (None = off; read once per finish),
  `count_turn(conn, cid, now)` (auto won a turn: `turns + 1`, stamps `started` once),
  `reset_chain(conn, cid)` (clears `reminded`, `turns`, `started`).
- `state(conn, cid) -> Result<bool, String>` (no row = `Ok(false)`, a read error = `Err(cause)`;
  the `!auto` command), `enabled(conn, cid) -> bool` (a missing row reads as off; a read error is
  WARN and off),
  `set(conn, cid, on) -> bool` (upsert, **clears `reminded`**), `reminded(conn, cid) -> bool`,
  `set_reminded(conn, cid, bool) -> bool`, `forget(conn, cid)` (`!clear` deleted the thread).
- `reminded` is also cleared by a finished turn that brought >= 1 chip (`jobs.rs` seam, `set_reminded(conn, cid, false)`, only when it was set), so the reminder is asked once per empty streak, not once per chain; reminder turns still count toward the cap.
- `reminded`, `turns`, `started` and the [ledger](#ledger) belong to the running chain: the owner's message
  (`Jobs::owner_spoke` → `reset_chain`), `!auto on` (`set`) and any `Stop` reset them, so a new
  owner turn starts a new chain with a fresh cap.

## The decision (`auto_chip::decide_with(reminded, chips, seen) -> Step`)
`decide(reminded, chips)` = `decide_with` with an empty ledger. The sort is
`auto_chip::split(chips, seen) -> Split { queue, card, filtered }` ([Dropped chips](#dropped-chips)).
| chips after the turn | step |
|---|---|
| at least one left after the filter | `Step::Queue(their prompts, in card order)` — the filtered ones are skipped, not the whole card (owner: 3 chips, 2 forbidden → run the 1) |
| all forbidden | `Step::Stop(Stop::OnlyForbidden)` — the chip card is posted for the owner |
| none queueable, some owner-action / conditional (forbidden may mix in) | `Step::Stop(Stop::OwnerOnly)` — card holds `Split::card` (repeats left out) |
| every chip already in the ledger | `Step::Stop(Stop::Repeats)` — no card (nothing new) |
| none, no reminder yet | `Step::Remind` — one turn with [`REMIND_PROMPT`](#the-reminder); the flag write fails (`set_reminded` false) → `Stop::Store` instead, no reminder turn (ERROR `auto-chip: reminder flag not stored`; ROADMAP §3 P3, 2026-11-23: an unstored flag reads `false` next finish, so every empty turn would remind again) |
| none, second empty turn in a row (the flag is set; a turn with chips clears it) | `Step::Stop(Stop::Nothing)` |
| error turn, an `ask_user` card or an open gate (any gate open on the thread, `GateStore::has_open`, the goal loop's rule — also one an earlier turn left open; ROADMAP §3 P2, 2026-11-22) | no step: the chain pauses (`auto-chip: chain paused`, `gate_open = true`), the normal cards post, and the thread gets `stopped(Stop::Paused)` (`⏸ !auto — paused …`; ROADMAP §3 P2, 2026-11-23) |
| another turn already queued in the thread (`Jobs::queued_behind`) | no step (`auto-chip: chain paused`, `busy = true`): that turn's end decides, so two chains never stack (ROADMAP §3 P1, 2026-11-22) |
| the goal loop also wants the turn | no step: goal outranks auto ([next-turn](next-turn.md); INFO `next_turn: skipped loser=auto`, `reminded` not written) |

The stop resets the chain (`reset_chain`) and leaves `enabled` alone: the next owner turn starts a
new chain.

**No cap on the batch** (owner 2026-11-22): every chip the model sent and the rule allows goes into
the batch — the harness asks the model for at most 7 per turn, and the card itself can show up to
`BUTTON_LIMIT` = 12; nothing in the loop trims the list.

## Ledger
ROADMAP4 M2 (owner gate A 2026-11-24, D2 = whole chain). Table `auto_chip_seen(channel_id,
label_norm, first_turn, times, outcome, PK(channel_id, label_norm))`, `auto_chip::SEEN_SCHEMA`
(`lib.rs` `MIGRATIONS`, last step).
- `label_norm(label)`: NFC (`unicode-normalization`, already a bot dependency), lower case,
  whitespace runs → one space, trimmed, every digit run → `#`, first 60 chars. `ไล่ bullet 36 ตัว`
  and `ไล่  Bullet 34 ตัว` are one key.
- `record_seen(conn, cid, labels, outcome) -> bool`: the seam writes the queued chips' labels with
  `outcome = "queued"` (upsert: `times + 1`; `first_turn` = the chain's `turns` at first write).
  Failure: WARN `auto-chip: ledger not written` (channel, error, count); the queue goes on.
- `seen(conn, cid) -> Vec<(label_norm, outcome)>` (write order); read error: WARN
  `auto-chip: ledger not read`, empty (nothing dropped as a repeat).
- Cleared by `reset_chain` (owner message, any `Stop`), `set` (`!auto on/off`) and `forget`
  (`!clear`); failure WARN `auto-chip: ledger not cleared`, `reset_chain` returns `false`.

## Dropped chips
ROADMAP4 M2, `auto_chip::split`, label only (like `forbidden`), per chip in this order:
1. `forbidden` → card (`Filter::Forbidden`).
2. `owner_action(label)` → card (D6: the owner may want to press it). Regex
   `(?i)\b(?:confirm|approve|press|click|decide|tell me|choose)\b` + Thai
   `กดยืนยัน|กด(?:ปุ่ม|การ์ด)|ยืนยัน|ตัดสินใจ|เลือก(?:ทาง|แบบ)|บอกงาน|บอกว่า|ให้คุณ`.
3. `label_norm` in the ledger → dropped, **not** carded (`Filter::Seen`).
4. Among the rest, `conditional_pair(a, b)` → both carded (D3): both labels start with
   `ถ้า|if|when|เมื่อ|unless` (case-insensitive, English as a word), or one holds `revert|ย้อน|ถอย`
   and the other `keep|คง`. O(n²) over ≤ 12 chips (`ponytail:` note).
- With `Queue`, `Split::card` posts as the held-back card (was `held_back`, forbidden only; the goal
  loop still uses `held_back`). With a filter stop (`OnlyForbidden` / `OwnerOnly` / `Repeats`) the
  card is `Split::card`, never the repeats; `Cap` / `Time` stops still card every chip.
- INFO `auto-chip: chips dropped` (job, channel, `reason = owner_action|seen|conditional`,
  `carded`, `labels`), one line per reason, on `Queue` and `Stop`.
- Ceiling: a keyword heuristic. `Rebase on main`, `Add the module` pass; a chip like
  `ทำ N145 ทาง A: …` passes (`ทาง` alone is not `เลือกทาง`).

## Caps
Owner 2026-11-23 (ROADMAP §5.1 decision 4, option C): the goal loop's defaults.
- `auto_chip::Limits { max_turns, max_hours }` from `[saengharness] auto_chip_max_turns` (0,
  0..=10000) / `auto_chip_max_hours` (0, 0..=168); 0 = no cap, `over_limit` never trips on it
  (owner 2026-11-24: default 0, was 10000 / 72, before that 200 / 12) via `Backends::auto_chip_limits`
  (`RunBackend::auto_chip_limits`, default `Limits::default()`) ([config](config.md)).
- `auto_chip::over_limit(chain, limits, now)` runs before `decide`: `turns >= max_turns` →
  `Stop::Cap(n)`; `started > 0 && now - started >= max_hours * 3600` → `Stop::Time(h)`. A capped
  turn's chips post on the normal card (the owner decides).
- Counted only when auto **wins** the arbiter (`Jobs::count_auto_turn`, both `Queue` and the
  reminder); a loser counts nothing. Count store failure: WARN `auto-chip: chain turn not counted`
  (the cap may allow one extra turn).

## Forbidden work (`auto_chip::forbidden`)
Six families only (owner 2026-11-22: a long keyword net was too hard to control):
`(?i)\b(?:commit|merge|push|pr|pull[- ]request|test|tests|testing|coverage|cov)\b`
`|คอมมิต|เทสต์|ทดสอบ|ครอบคลุม`. Matched on the chip's **label only** — the heading the owner
sees on the card, never the longer prompt behind it (owner 2026-11-22), so a chip titled
`Add the module` runs even when its prompt says “commit and push it”.
`\b` keeps `test` out of `latest` and `pr` out of `product`; the Thai words have no word breaks
to match on. Outside the six families the loop may run a chip (`Rebase on main`, `Deploy to
production`, `build release` are not banned); the bot's own rules still forbid the destructive
parts of those turns, and a chip naming commit/merge/push/PR/test/coverage is always the owner's.

## The reminder
`auto_chip::REMIND_PROMPT` (English only, `\n` between its three lines):
> Your last answer had no follow-up block I could read. Is there really nothing left to do for
> this thread's task, or did the block go missing or use the wrong format? Do not repeat or
> summarize your last answer and do no new work. If steps are left, reply with only the block, in
> exactly this format:
> `<suggest_followups>{"followups":[{"prompt":"...","label":"..."}]}</suggest_followups>`
> If nothing is left, reply with one line saying why and an empty block:
> `<suggest_followups>{"followups":[]}</suggest_followups>`

ROADMAP §3 P3 (2026-11-23): it carries only the block's shape, no copy of the harness rule
(`crates/harness/src/prompt.rs` `FOLLOWUPS` is private and bot does not link the harness crate),
so nothing drifts; the old "answer again with the block" wording could make the model repeat its
whole answer. An empty block parses as no chip: the model's way of saying "nothing left" (and
then `Stop::Nothing`).

## Flow (one finished turn, mode on)
1. `jobs.rs` takes the chips (`Backends::take_followups`) and reads the thread's mode + flag.
2. `auto_chip::decide` picks the step; `Queue` announces `auto_chip::queued(n)` and starts ONE job
   with the batch built by `auto_chip::next_prompt("", split.queue)` (the builder the goal loop shares,
   below): a single allowed prompt verbatim, else `cards::multi_prompt(&prompts, false)` — the
   multi-select pick's prompt, so the model does all of them in that turn, easiest first, and
   reports per task; `commit = false` swaps the pick's "commit as the repo rules require" for "Do
   not commit, merge or push in this turn: the owner does that. Run the changed file's own test or
   check before you call a task done" (ROADMAP §3 P2, 2026-11-23; the last sentence ROADMAP4 M3
   D5, 2026-11-24, E6; the owner's own pick keeps `true`), then the [ledger block](#ledger-block).
   `Remind` sets the flag and starts one `REMIND_PROMPT` turn; `Stop` posts `auto_chip::stopped(why)`.
3. With `Queue`/`Remind` the allowed chips leave the card (`job: follow-up chips dropped`, reason
   `the auto loop owns the next turns`, `count` + `held`; logged only when the turn brought chips,
   so a reminder turn logs no `count=0` line, ROADMAP §3 P3); the held-back ones
   (`auto_chip::held_back`, the forbidden labels) still post as their own chip card so a commit/test
   step is never lost (ROADMAP §3 P1, 2026-11-22; before, the whole card was dropped). With
   `OnlyForbidden` the full card posts as before and the owner picks.
4. The queued turn runs like any other; its own chips go through the same decision, so the chain
   continues turn after turn until the stop. Every automatic turn is a full turn: its summaries,
   verify gate, memory and feedback card behave as usual.

## Shared with the goal loop (`auto_chip::next_prompt(base, chips, ledger)`)
Owner 2026-11-23 (ROADMAP §5.1 option A): one builder for every turn made from chips. `ledger` =
`auto_chip::seen(conn, cid)` (ROADMAP4 M3; both call sites in `jobs.rs` read it).
- `base` empty (`!auto`): 1 allowed chip verbatim (no block), 2+ as `cards::multi_prompt`, a blank
  line, the [ledger block](#ledger-block); 0 = `None`.
- `base` = `GOAL_LOOP_PROMPT` (`jobs::advance_goal`): `base`, a blank line, `GOAL_CHIPS_HEAD`,
  then `1. …` per allowed chip, a blank line, the ledger block; 0 allowed = `base` alone. When the
  goal wins the arbiter the allowed chips leave the card and `held_back` posts the rest, as with
  `!auto` ([goal](goal.md)). The goal loop writes no ledger, so its block names `!auto`'s
  entries when the thread has a chain, else the rule alone.

## Ledger block
ROADMAP4 M3 (owner gate A 2026-11-24, D1 both layers, D5): `auto_chip::ledger_block(ledger)`,
English only, the last thing in every chip batch so the model sees what the chain already ran
(E2: `Gambler's Dice` re-offered 20 turns) and where skipped work goes (E7: handoff files).
- Ledger non-empty: `Already offered in this chain and not to be re-offered: <label_norm> (<outcome>); ….`
  then a newline and `LEDGER_RULE`. Items are `seen`'s write order, the last `LEDGER_MAX` = 20
  only (oldest dropped; 60-char keys keep the block under ~1.5 k chars). Keys are the normalized
  form (`ไล่ bullet # ตัว (queued)`), so a ticked counter reads as the same item.
- Ledger empty (a chain's first batch): `LEDGER_RULE` alone.
- `LEDGER_RULE` = `For any task you skip or cannot finish: write the reason and the unblocking step
  into the repo's docs/ (the page that owns the topic) in this turn, then do not suggest it again.
  Suggest only steps that bring the main task to its close; a shorter list is better than a padded
  one.`
- The multi-item block (`multi_item::maybe_inject`) is appended after it on a 2+ batch, so the
  rule sits mid-prompt there.

## Texts (`t!`, both languages)
`status_line(on)` (`🤖 !auto — on/off …`), `usage()`, `no_db()`, `queued(n)`
(`… N next step(s) go out as one turn`), `reminding()`, `read_failed(cause)`, `stopped(why)` (`⏹ !auto — …`, `⏸` for `Paused`; `Cap` /
`Time` name `auto_chip_max_turns` / `auto_chip_max_hours`; `Store` = the reminder flag was not
stored; `OwnerOnly` = `เหลือแต่ขั้นที่ owner ต้องทำเอง …` / `only steps the owner must take are
left …`; `Repeats` = `ทุก follow-up เคยคิวไปแล้วในรอบนี้ …` / `every follow-up was already queued in
this run …`). `status_line(true)` and `stopped(OnlyForbidden)` name all six families
(`commit/merge/push/PR/test/coverage`, Thai `เทสต์`; ROADMAP §3 P3, 2026-11-23). Every
notice carries the literal `` `!auto` `` in both languages (the smoke and the tests match on it).

## Log lines (target `bot::auto_chip`, prefix `auto-chip`, plus the seam)
- INFO `auto-chip: chips queued` (job, channel, count), `auto-chip: reminder sent`, `auto-chip: reminder flag cleared` (job, channel; a turn brought chips),
  `auto-chip: chain stopped` (job, channel, `why`, `chips`), `auto-chip: chain paused`
  (job, channel, `error`, `busy`, `reason`; posts the `Paused` line unless `busy`, whose queued
  turn is the owner's and decides itself); WARN `job: held-back chips not sent` (job, error,
  held).
- INFO `auto-chip: chips dropped` (job, channel, reason, carded, labels); WARN `auto-chip: ledger
  not written` / `ledger not read` / `ledger not cleared` (channel, error) ([Ledger](#ledger)).
- WARN `auto-chip: state not read` / `reminder flag not read` / `chain not read` / `state not
  stored` / `reminder flag not stored` / `turn not counted` / `chain not reset` / `row not
  forgotten` (channel, error); `auto-chip: chain turn not counted` (channel, reason).
- `job: follow-up chips dropped` with `reason = "the auto loop owns the next turns"`.
- `cmd: auto` (channel, arg), `cmd: auto result` (channel, `on` / `outcome = usage` /
  `reason = no bot db` / `reason = not stored`); ERROR `cmd: auto state not read` (bare toggle
  refused), WARN `cmd: auto state not read, explicit set`; ERROR `auto-chip: reminder flag not
  stored` (job, channel, `next`).

## Tests
- `crates/bot/tests/auto_chip.rs` (8): the forbidden table (the six families in English + Thai,
  and eight plain prompts that must pass, `product` / `production deploy` / `Rebase on main`
  included), label-only matching, **seven chips all allowed → seven prompts in the batch** (no cap
  of three), 3 chips with 2 forbidden → the one left, every chip forbidden → stop, no chip → remind
  once then stop, the reminder's wording and its English-only rule, the store (default off, toggle,
  flag reset, durable across a reopen).
- `jobs::auto_mode_reminds_again_after_a_turn_with_chips` — empty, reminder, chips, queued, empty,
  reminder again, empty, stop (4 prompts); smoke `smoke_auto_chip::the_reminder_comes_back_after_a_turn_with_chips`.
- `jobs::auto_mode_queues_the_chips_that_are_not_commit_or_test_work` — the real seam: prompt 2 is
  the allowed chip (verbatim, one chip), prompt 3 the reminder, a third empty turn stops, one chip
  card holding only the held-back `Merge` chip.
  `jobs::auto_mode_queues_nothing_while_another_turn_waits_in_the_thread` — two jobs in one thread:
  the first queues no auto turn, the prompts are exactly the two jobs. `jobs::auto_mode_sends_the_allowed_chips_as_one_turn` — five chips, one forbidden: the four
  allowed become one `cards::multi_prompt` turn in card order (`Do all 4 …`), without the forbidden
  chip, which gets its own card.
  `jobs::auto_mode_stops_when_every_chip_is_commit_or_test_work` — nothing queued, the card is
  stored, the mode stays on.
- `auto_chip::the_chain_stops_at_the_goal_loops_turn_and_hour_caps`, `auto_chip::the_chain_counts_its_turns_and_resets`,
  `jobs::auto_mode_stops_at_its_turn_cap` (cap 2, a chip every turn → 2 auto turns, the stop line,
  the third chip on a card, the chain reset). Smoke S11.219 (`smoke_auto_chip::the_loop_stops_at_its_turn_cap`).
- `auto_chip::next_prompt_shapes_chips_the_same_for_auto_and_the_goal_loop`,
  `jobs::a_goal_loop_turn_carries_the_allowed_chips_and_cards_the_commit_one`; smoke S11.220
  (`smoke_goal_card::a_goal_loop_turn_carries_its_allowed_chips`).
- ROADMAP §3 P2 (2026-11-23): `auto_chip::next_prompt_shapes_chips_the_same_for_auto_and_the_goal_loop`
  (an auto multi-prompt says `Do not commit`), `cards::` multi-select test (the owner's pick keeps
  the commit rule), `jobs::auto_mode_pauses_on_a_gate_an_earlier_turn_left_open` (the paused line
  posts); smokes S11.216 (now also reads the paused line back) and S11.227
  (`smoke_auto_chip::the_auto_multi_prompt_leaves_commits_to_the_owner`).
- ROADMAP4 M3 (2026-11-24): `auto_chip::next_prompt_names_the_chain_ledger` (block shape, empty
  ledger = rule, `LEDGER_MAX` cut, D5 line, single chip carries nothing, goal base ends with the
  block), `auto_chip::next_prompt_shapes_chips_the_same_for_auto_and_the_goal_loop` (pins the
  rule after both shapes), `jobs::auto_mode_batches_carry_the_chain_ledger` (real seam: batch 1 =
  rule alone, batch 2 names batch 1's normalized labels `(queued)`); smoke S11.227 extended (a
  second live batch reads `docs (queued); store (queued)` back from the real db).
- ROADMAP4 M2 (2026-11-24): `auto_chip::owner_action_chips_are_told_apart_from_work`,
  `auto_chip::a_conditional_pair_is_carded_and_nothing_queued`,
  `auto_chip::label_norm_folds_counters_case_and_spaces`,
  `auto_chip::a_queued_chip_is_dropped_next_turn_until_the_chain_resets` (ledger, `reset_chain`,
  `forget`, both stop texts), `jobs::auto_mode_cards_an_owner_action_chip_and_drops_a_repeat` (real
  seam: owner action carded, ticked-counter repeat neither queued nor carded, `Repeats` stop, ledger
  reset); smoke S11.247 (`smoke_auto_chip::a_repeated_chip_is_not_queued_twice`).
- `commands::the_auto_command_toggles_the_followup_loop` — toggle, on/off, the usage line, no db.
- ROADMAP §3 P3 (2026-11-23): `auto_chip::the_state_read_tells_off_from_unreadable`,
  `commands::bare_auto_with_an_unreadable_state_changes_nothing`,
  `auto_chip::the_status_line_and_the_stop_name_all_six_families`,
  `auto_chip::the_reminder_quotes_the_followups_rule_and_an_example` (asks for the block only),
  `jobs::the_reminder_logs_no_dropped_chips`,
  `jobs::an_unstored_reminder_flag_stops_the_chain_instead_of_reminding`; smokes S11.240
  (`smoke_auto_chip::the_reminder_asks_for_the_block_only`), S11.241
  (`smoke_auto_chip::an_unstored_reminder_flag_stops_the_chain`).
- Live smoke `smoke_auto_chip` S11.209 (`tests/smoke_auto_chip.rs`): a real thread in the test
  channel, the real `Jobs` + `Backends` on a scripted provider — turn 1 answers with two chips (one
  allowed, one `commit`), the allowed prompt really runs as turn 2 and its answer posts, the
  held-back `Commit` chip posts on its own card (S11.215); turn 2 answers with only a `merge` chip,
  that card is posted and the loop stops (2 chip cards). Unverified: a real client press on them.

## Not here
- No stale stop (ROADMAP4 M4 `Stop::Stale(k)` / `auto_chip_stale_batches`, skipped, owner gate A
  2026-11-24): a batch the filter empties already stops the chain on that finish (`OwnerOnly` /
  `Repeats` / `OnlyForbidden`, [Dropped chips](#dropped-chips)), so "k empty batches in a row" can
  never accumulate; M2 stops one batch earlier than any k >= 1 would. Reopen only if a later rule
  lets an empty-after-filter batch run on.
- No backoff. The caps are per chain (see [Caps](#caps)), not per thread lifetime.
- The mode itself is state, not a setting (no card/button): `!auto` is the switch.
- No cross-thread mode: one thread's `!auto` never moves another thread's chips.

## ROADMAP4 (2026-11-24, closed; the file is gone)
Why the ledger, the drop classes and the ledger block exist. Evidence from three `!auto` threads
(Anvil, 2026-11-22 18:21 → 2026-11-24 00:52, read from `transcript`, `cards`, `gates`,
`turn_usage`, `auto_chip`): A `TH22` 158 turns / 146 auto batches / 30 h / $13.02;
B `TH23` 140 / 135 / 28 h / $7.28; C `TH24` 46 / 37 / 29 h / $4.31.
- E1 owner-only chip looped: `กดยืนยัน w46 …` was a chip in 53 of B's 135 batches, every answer
  `blocked (owner-only)` → `owner_action` → card (D6).
- E2 a done/declined chip re-offered: `Gambler's Dice` 20 turns, `ไล่ bullet 3x ตัว` 19 (counter
  ticking 37→36→34) → `auto_chip_seen` + `label_norm` (digits → `#`), whole chain (D2), and the
  `Already offered …` line of the [ledger block](#ledger-block).
- E3 keep-or-revert pairs in one batch (11 in B) → `conditional_pair` → both carded (D3).
- E4 exactly 3 chips every turn (B 135/135) → harness `FOLLOWUPS` bullet rewritten, "never pad"
  ([harness followups](harness.md#followups), M1).
- E5 `seal … full suite` passes `forbidden` → kept as is (D4: six families, owner 2026-11-22; the
  rule-check's R6 notice covers it).
- E6 "done" on a doc edit (65 of 74 P7 notices) → `multi_prompt(.., false)` adds "Run the changed
  file's own test or check before you call a task done" (D5).
- E7 skipped work in `docs/handoff-<date>.md` → `LEDGER_RULE` (document once under the owning
  page, then drop).
- Milestones: M1 harness bullet (S11.246, not green: DeepSeek balance), M2 ledger + drop classes
  (S11.247), M3 ledger block + D5 (S11.227), M4 stale stop skipped ([Not here](#not-here)), M5 =
  this fold. D1 both layers: the harness bullet reaches every Anvil turn, the bot filter and block
  every backend's auto/goal turn.
