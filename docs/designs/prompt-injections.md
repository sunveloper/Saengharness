# Design: fewer stacked per-turn instructions

Status: step 1 (D) built 2026-12-07 (layout: [prompt-injections](../prompt-injections.md#turn-start-blocks)); steps 2-4 not built. Inventory: [prompt-injections](../prompt-injections.md). Measurement: the `op=turn.inject` log line in `crates/bot/src/jobs.rs` `run_job`.

## Problem
- Up to 14 automatic blocks are added to the owner's message in one turn (memory, goals and markers, multi-item, workspace, suite gate, owner emails, keeper, send_file, output schema, tree watch, skill hint, rules fold, marker feedback, memory nudge).
- The blocks sit between, before and after the owner's task with no separator. The model treats each block as an order of equal weight, so it skips steps of the real task or spends the turn on procedure.
- Most block text does not change between turns, yet the bot resends it every turn.

## Goals
- The owner's task is the first and clearly marked instruction of every turn.
- Each turn sends only what changed since the last turn, plus the rules that must hold on every turn.
- One budget caps the injected chars per turn. Every dropped block is logged.
- Nothing is lost: a rule that is enforced today (hooks, guards, gates) stays enforced.

## Non-goals
- Changing what the guards enforce (rule hook R4-R6, worktree guard, merge guard).
- Rewriting the text of each block. Only placement, frequency and budget change here.
- Changing the after-turn extra turns (goal, auto-chip, continue, chain). `next_turn::PRIORITY` already runs one per finish.

## Candidates (from the inventory)
| | Change | Gain | Cost or risk |
|---|---|---|---|
| A | Move static blocks into the per-thread rules or system prompt; send per-turn deltas only | Biggest cut in chars; the text arrives once | A resumed Claude CLI session keeps its first system prompt, so a static block that changes later needs a delta path. Text that sits far from the task can be forgotten in long sessions. |
| B | Turn optional procedures into owner-pressed buttons, as sync-docs now is | Removes the text completely | The owner must press; only fits optional steps |
| C | One char budget per turn with a priority order | Hard ceiling; logged drops | Blocks are dropped without the model knowing, unless a note says so |
| D | One `[Harness context]` section after the owner's text, owner task marked first | The task stays clearly separate; cheap; no behaviour lost | Chars are not cut |

## Decision (recommended): D now, then A for the static blocks, B for two blocks, C last
1. **D: one section** (step 1). `run_job` builds the owner's text first under `[Task]`, then every block under one `[Harness context: standing rules, not tasks]` heading, in a fixed order. This is cheap, keeps every rule, and gives the model one clear split between task and procedure.
2. **A: send static blocks once, then deltas** (step 2). Blocks 2 (marker contracts part), 6, 7 and 8 never change inside a thread:
   - Send each once, on the thread's first turn or after `/clear`.
   - Store a hash per block in the session dir (`<data>/sessions/<cid>/injected.json`).
   - Resend a block only when its hash changed, or every N turns as a refresher. N is set in config, default 20.
   - Blocks 4 (workspace) and 5 (suite gate) change per turn, so they stay as one line each.
3. **B: buttons** (step 3):
   - 13 marker feedback becomes a notice card with a "fix markers" button.
   - 14 memory nudge becomes a "review memory" button on the post-turn card, every Nth turn.
   - Neither is needed for the turn's task.
4. **C: budget** (step 4, only if `op=turn.inject` still shows turns over the cap after 1-3):
   - Add `[saengharness] inject_budget_chars` with a priority order.
   - Drop low-priority blocks first, and add one line naming the dropped blocks.
   - Log `op=turn.inject dropped=..`.

Why not A first: a resumed session has edge cases (a stale system prompt, a `/clear` reset, Anvil versus the CLI backends). D gives most of the clarity gain with no behaviour risk. The measurement from steps 1-2 then shows whether A and C are still worth their complexity.

## Implementation plan
- Step 0: collect a week of `op=turn.inject` lines, then record the median and p95 of `chars` per backend in this doc.
- Step 1 (D), built 2026-12-07 (`jobs.rs` `Injected::add`/`fold`/`render`, `BLOCK_ORDER`; test `jobs::turn_inject_renders_task_first_then_one_context_section_in_fixed_order`):
  - Code: in `crates/bot/src/jobs.rs` `run_job`, collect the block strings in the existing `turn.inject` recorder instead of appending them inline, then render `[Task]` and `[Harness context ...]` once. Prepended blocks (skill hint, marker feedback, rules fold) move into the section too, except the rules fold on a new thread, which stays first.
  - Test: `crates/bot/tests/jobs.rs`, the rendered prompt has the owner text first and every block under one heading, in the fixed order.
  - Docs: `docs/prompt-injections.md`, plus the backend rules payload line that names the section heading.
- Step 2 (A):
  - Code: a new module `crates/bot/src/jobs/injected.rs` holds the hash store. Static blocks pass through it, and `/clear` resets the store.
  - Test: a block is sent on turn 1, skipped on turn 2, resent on a hash change and on turn N.
  - Config: `config.example.toml` gets `inject_refresh_turns = 20`, read as `keys::`.
  - Docs: `docs/config.md`.
- Step 3 (B):
  - Code: `marker_feedback.rs` and `memory_tool.rs` post cards and route buttons, following the `post_turn.rs` and `router.rs` sync-docs pattern.
  - Tests: a click starts the job. Remove the old inline block tests.
- Step 4 (C), optional: add the budget and priority, with tests for the dropped-block order.

## Verification
- `cargo test -p bot --test all turn_inject`
- `cargo test -p bot --test all injected` (step 2)
- `cargo check -p bot --tests`
- `cargo xtask gate --only check-config` (step 2 and later)
- Before and after: compare the median and p95 of `op=turn.inject chars=` per turn. Check by hand in a test thread that a multi-step owner task finishes every step.

## Open questions for the owner
- Is the N-turn refresher in step 2 acceptable, or should a static block be sent only once per thread?
- Should a block dropped by the step 4 budget be named to the model, or only logged?
