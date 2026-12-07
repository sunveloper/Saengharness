# Design: fewer stacked per-turn instructions

Status: step 1 (D) built 2026-12-07 (layout: [prompt-injections](../prompt-injections.md#turn-start-blocks)); step 2 (A) built 2026-12-07 as revision 3, claude and Anvil only ([once per session](../prompt-injections.md#once-per-session-claude-and-anvil-design-step-2)); step 3 (B) built 2026-12-07 ([owner-pressed](../prompt-injections.md#owner-pressed-never-automatic)); step 4 not built. Inventory: [prompt-injections](../prompt-injections.md). Measurement: the `op=turn.inject` log line in `crates/bot/src/jobs.rs` `run_job`.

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
- Step 2 (A), revision 2 (2026-12-07, after the first build attempt was blocked):
  - Finding: `run_job` renders the prompt (`jobs.rs` `Injected::render`) before the backend decides whether it resumes the session. Each backend decides alone, and the decision can turn fresh mid-turn:
    - claude (`claude/run.rs`): a cold cache drops the session id, a rollover sets `resumed = false`, and a stale resume is retried fresh.
    - Anvil (`backends/harness_turn.rs`): `force_new` or a missing `main.json` starts fresh.
    - agy and grok (`agy/acp.rs`): a failed `session/resume` falls back to `session/new` without notice.
    - codex (`codex/app_server.rs`): a failed `thread/resume` falls back to `thread/start`.
  - So `run_job` has no reliable resume signal. A block skipped on a guess would never reach a fresh session.
  - Precedent: `claude::run::dedupe_inject` (`claude/run.rs`) already stubs the memory block per backend when `resumed` is true and the hash is unchanged. claude and Anvil use it.
  - Revised plan:
    - `run_job` still renders the full prompt and hands `Backends` a per-job list of skippable static blocks. `jobs/injected.rs` keeps the per-block hash and turn store and the refresh count.
    - Each backend removes a listed block only when it truly resumed: claude uses its final `resumed`; Anvil uses `!(force_new || fresh) && session_warm`; agy and grok use the ACP session's resumed flag; codex uses `Thread.resumed`.
    - The backend returns the names it removed. `jobs.rs` updates the store and logs `op=turn.inject skipped=..` after the turn.
  - Goals block: `goal.rs` `inject_blocks` joins the state and the contracts into one string. It must return them as two parts, so the contracts can be skipped and the state is still sent every turn.
  - Files: `jobs.rs`, `jobs/injected.rs`, `claude/run.rs`, `backends/{harness_turn,agy_turn,grok_turn,codex_turn}.rs`, `goal.rs`, config, docs.
  - Superseded first plan: `run_job` skips on its own, and `/clear` resets the store.
  - Trade-offs (owner asked 2026-12-07):
    - Gain: blocks 2 (contracts part), 6, 7 and 8 are sent once per session instead of every turn. Their size is unmeasured; the estimate is 1-3k chars per turn, and the contracts are most of it. The model sees fewer repeated rules beside the task.
    - Cost: touches 5 backend turn paths plus `goal.rs` (size L); each backend's resume detection is a new place for a regression.
    - Risk: compaction or the CLI's own context trimming can drop a block the bot believes was sent. The model then works without it until the next refresh (up to `inject_refresh_turns` turns). `dedupe_inject` already handles this for claude and Anvil; agy, grok and codex expose no compaction signal.
    - Risk: step 1 (D) already separates the task from the procedure text. The extra gain from A is unproven until step 0 data exists.
    - Compaction facts (checked 2026-12-07):
      - claude: `claude/run.rs` reads `compacted(&out.stdout)` after the turn and then does not record the hash (`inject_hash.filter(|_| !was_compacted)`).
      - Anvil: `harness_turn.rs` calls `save_inject_hash(.., inject_hash.filter(|_| !compacted))`.
      - In both, the next turn sends the full block again. The block is missing only from the compaction point to the end of that turn.
      - The claude SessionStart "compact" hook re-prints the repo rules (`repo_rules_context`), not the inject blocks.
      - agy, grok and codex give no compaction signal.
    - Revision 3 scope: skip static blocks on claude and Anvil only, through the existing `dedupe_inject` path. agy, grok and codex always get the full prompt. No `inject_refresh_turns` key: the compaction reset replaces the refresher. Files: `jobs.rs`, `claude/run.rs`, `backends/harness_turn.rs`, `goal.rs`, docs.
    - Who is affected (checked 2026-12-07):
      - Only the thread's top-level turn, built by `jobs.rs` `run_job`. That is the main claude CLI session, or the Anvil main session (the orchestrator included).
      - Anvil sub-agents never receive the `run_job` blocks. Their prompt is the brief, plus the system prompt from `crates/harness/src/prompt.rs`, plus `sub_agent_rules.md`. `harness/src` has no `[Harness context` or `[Multi-item request` text.
      - `prompt.rs` already folds send_file into a sub-agent's system prompt once (`SEND_FILE`).
      - A sub-agent's prompt is unchanged by step 2.
      - Sub-agents that the claude CLI starts itself (its Task tool) get their prompt from the CLI, not from the bot.
    - Alternative: run step 0 first (install the build, collect `op=turn.inject` for a week), then build A only if the static blocks are a large share of `chars`.
  - Built 2026-12-07 (revision 3):
    - `claude::run::dedupe_inject(prompt, blocks, resumed, last, backend)` takes `(name, text)` blocks from `Backends::turn_inject_blocks` (`goal_contracts`, `owner_emails`, `keeper`, `send_file`) and stubs each with `inject_stub(name)`. It logs `op=turn.inject.stubbed`.
    - `goal.rs` `Goals::inject_parts` / `turn_parts` return `(state, contracts)`; only the contracts are passed as a block.
    - Deviation: no `jobs/injected.rs`, no `injected.json` and no `inject_refresh_turns` key. The per-block hashes live in the existing rollover state field `inject_hash` as `name=hash;...`. An old bare hash matches no block, so one turn after the upgrade sends everything whole. Its reset paths (fresh session, compaction, `!compact`) are unchanged.
    - Deviation: `op=turn.inject skipped=` is not logged from `run_job`; the backend logs `op=turn.inject.stubbed`.
    - Tests: `claude_run::dedupe_inject_stubs_each_unchanged_static_block_and_sends_a_changed_one`, `claude_run::old_single_inject_hash_state_parses_and_sends_blocks_whole`, `claude_run::inject_static_blocks_stubbed_on_resume_and_whole_after_compaction`, `goal::inject_parts_split_goal_state_from_marker_contracts`, `backends::claude_resumed_turn_stubs_the_unchanged_goal_block`.
  - Superseded (revision 1-2): tests for a resend on turn N, and the `inject_refresh_turns` config key.
- Step 3 (B):
  - Code: `marker_feedback.rs` and `memory_tool.rs` post cards and route buttons, following the `post_turn.rs` and `router.rs` sync-docs pattern.
  - Tests: a click starts the job. Remove the old inline block tests.
  - Built 2026-12-07:
    - One turn-end card from `jobs.rs` `Jobs::post_turn_end_card` holds both buttons, not the `post_turn.rs` feedback card. Deviation: `post_turn::check` runs only for a repo-bound, non-error turn, but marker feedback and the memory count apply to every turn.
    - Fix markers: the turn text (feedback block, then the failed `SAENGHARNESS_MEMORY` note) is stored in `cards` (kind `markerfix`) by the notice's message id and read at click time.
    - Review memory: two ids. `saengharness:memreview:tool` (harness, `NUDGE_BODY`) and `saengharness:memreview:marker` (CLI backends, `memory::curated::NUDGE`), since a CLI backend has no `memory` tool.
    - The harness `review_nudge` hook no longer adds the nudge; on a pressed review turn it appends only `NUDGE_GATE` (delete rule, review-turn staging).
    - Router: `marker_fix`, `memory_review` and `sync_docs` share `start_bot_turn`.
    - `BLOCK_ORDER` lost `marker_feedback` and `memory_nudge` (12 names).
    - Tests: `jobs::an_unreadable_gate_or_preference_marker_posts_the_fix_card_and_injects_nothing`, `jobs::a_goal_loop_turn_skips_the_marker_fix_card`, `jobs::a_due_memory_review_offers_the_button_and_injects_nothing`, `router::marker_feedback_fix_click_sends_the_stored_block_and_disables_itself`, `router::memory_review_click_sends_the_nudge_body_and_disables_itself`, `memory_ui::memory_review_*`, `memory_tool::memory_hook_appends_only_the_delete_rule_on_a_pressed_review_turn`.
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
