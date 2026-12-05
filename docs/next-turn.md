# next-turn arbiter (`crates/bot/src/next_turn.rs`)

ROADMAP §5.1, owner option A (2026-11-23). One finished turn starts at most ONE bot turn.

## Drivers and priority
`next_turn::PRIORITY` = goal > auto > continue > chain (owner 2026-11-23).
- goal: the repo goal loop ([goal](goal.md)); `GOAL_LOOP_PROMPT`.
- auto: `!auto` chips / its one reminder ([auto-chip](auto-chip.md)).
- continue: `!continue n` nudge ([jobs](jobs.md#continue-mode)).
- chain: the follow-up timer card ([jobs](jobs.md#follow-up-chain-followuprs)).

## Flow (`Jobs::run_job` finish, `jobs.rs`)
0. `Jobs::flush_held` ([held-message](held-message.md)): this job's `Queued` held cards start one `TurnKind::Owner` job before `Facts` are read, so `queued_behind` is true and every bot driver yields to it.
1. `Facts { error, asked_user, gate_open, queued_behind }`, read once. `gate_open` = any open gate on the thread (`GateStore::has_open`).
2. `Jobs::propose` (read-only, writes no store) → `Wants` + `ChainPlan`:
   - goal: `next_turn::goal_wants_turn(goal, moved, stall_turns)`: the stall the turn would reach, then `goal::loop_step == Continue`.
   - auto: `auto_chip::decide` gives `Queue` or `Remind` (skipped when held or error).
   - continue: on, rounds left > 0, `!owner_must_answer(result, gate_open)` (its own wording rule stays).
   - chain: `ChainPlan::Offer(attempt, prompt)` (`resolve_followup_prompt(followup_source)`, `AUTO_FOLLOWUP` on, `next_attempt`). `Off` / `Done` / `Nothing` start nothing.
3. `next_turn::arbitrate(&facts, &wants) -> Decision { winner, losers }`. No winner on `error` or `Facts::held()` (`asked_user || gate_open || queued_behind`).
4. Only the winner writes its store and calls `start`:
   - auto: `set_reminded` / queue. Loser: INFO `next_turn: skipped loser=auto`.
   - chain: `offer_chain`. Loser: no card, no timer.
   - continue: decrements the round. Loser: no round spent.
   - goal: `count_turn`, `bump_continuation`, `delete_once`. Any other winner, or a goal step the store no longer allows: `goal: loop chain skipped` (WARN `reason="goal did not win the arbiter"`).
   - Any winner other than the chain cancels a chain card armed on an earlier turn (`cancel_chain(replaced)`, D4).
5. Stop/pause notices still post per driver (`!auto` stopped, continue paused/rounds used up, goal paused/stall/cap/time, `chain_done`), with no turn.

## Owner decisions (2026-11-23, option C)
- (2) one `Facts::held`; continue keeps `owner_must_answer`.
- (3) then the owner's follow-up (option A): a goal turn's allowed chips ride the next loop prompt via `auto_chip::next_prompt(GOAL_LOOP_PROMPT, chips)`, the forbidden ones post on a card, as with `!auto` ([auto-chip](auto-chip.md#shared-with-the-goal-loop-auto_chipnext_promptbase-chips-ledger)).
- (4) `!auto` capped per chain: `auto_chip_max_turns` / `auto_chip_max_hours`, default 0 = no cap (owner 2026-11-24; was 10000 / 72, then 200 / 12), counted only when auto wins ([auto-chip](auto-chip.md#caps)).
- (5) losers write nothing. (6) error turn = goal retry only.

## Errors
- Error turn: no winner. Continue stops (`continue_error`). The goal schedules its own retry (`retry_goal`). `!auto` stays on.

## Fixed (ROADMAP §5.1 D1-D7)
- D1: `!auto` + `!continue` used to start two turns and spend a continue round.
- D2: the goal's `count_turn` ran before its `queued_behind` skip. Now the skip is checked first.
- D4: a stale chain timer fired a third prompt.
- D5: one finish armed both chain and continue.
- D6: four pause rules → one `Facts::held` (continue keeps its wording check).
- D3 (a parked start registers nothing, so the next driver fired too): moot, only one driver starts per finish.
- D7 (`attempt=0` on auto/continue): unchanged. The chain round resets after another driver's turn.

## Log lines
- INFO `next_turn: decided` job, channel, winner (`none`|driver), losers (`a,b`), facts.
- INFO `next_turn: skipped` channel, winner, loser, reason (`other driver` | `held`).

## Tests
- `next_turn::*`: priority, every pair, each pause fact, goal proposal writes nothing.
- `jobs::auto_and_continue_on_start_one_turn_per_finish`
- `jobs::a_chain_armed_earlier_is_cancelled_when_another_driver_wins`
- `jobs::continue_outranks_the_follow_up_chain`
- `jobs::a_goal_skipped_behind_a_queued_turn_counts_no_stall`
- Smoke S11.218 `smoke_next_turn`.
