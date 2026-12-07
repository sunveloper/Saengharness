# Prompt injections inventory

Owner 2026-12-07: many instructions reach the LLM in one turn, and it often finishes only some of them. This page lists every automatic injection point, so a redesign starts from one list. Update it whenever an injection is added, removed or moved.

The automatic sync-docs refusal was removed on 2026-12-07 and replaced by a post-turn button ([sync-docs](sync-docs.md)).

## Turn-start blocks (stack in one turn)
All are built in `crates/bot/src/jobs.rs` `run_job` and collected by the `Injected` recorder (`add(name, text)`; blank text skipped), never appended inline. `Injected::render` then builds the prompt once (design step 1, built 2026-12-07):

```
<new-thread folded rules, Anvil only, ending "The owner's message:">   (only block before [Task])
[Task]
<owner text>

[Harness context: standing rules, not tasks]

<blocks 1-11 in row order, blank line between>

<language anchor, new thread only: always the last line>
```

- Order is fixed by `jobs.rs` `BLOCK_ORDER` (row order, `rules_fold` anchor last), whatever order `run_job` adds them in.
- No block at all: the owner's text goes alone (no `[Task]`, no section).
- A `!browser` turn (owner text starts with `dispatch::commands::BROWSER_PROMPT_PREFIX`) keeps that prefix first, without `[Task]`: `harness_turn::browser_turn` reads the prompt start.
- Constants: `jobs::TASK_HEADER`, `jobs::HARNESS_CONTEXT_HEADER`. `assets/prompts/backend_rules.md` (Precedence) names both.
- Callees that wrap a prompt get an empty one and return only their block: `multi_item::maybe_inject_at` (runs on the owner text, block = the suffix), `inject_external_changes("")`, `send_file::prompt_with_line("")`.
- Rows 13 and 14 are no longer turn-start blocks (design step 3, built 2026-12-07): see [owner-pressed](#owner-pressed-never-automatic).
- Transcript and session-limit retry get the owner text (`owner` in `run_job`), not the rendered prompt.
- The backend's static-block dedupe (`claude::run::dedupe_inject`) finds each block by its last occurrence (`rfind`): `add` stores it verbatim.

## Once per session (claude and Anvil, design step 2)
Only on claude and Anvil, and only on the thread's top-level turn (`run_job`), these static blocks are sent whole once per backend session, then replaced by a one-line stub (`claude::run::inject_stub(name)`, which names the block and says it still holds):
- `goal_contracts`: the marker-contracts part of row 2 (`Goals::turn_parts` second half: `GOAL_CONTRACT`/`GOAL_DRAFT_CONTRACT`, `GATE_CONTRACT`, `PREF_CONTRACT`). The goal / gates / prefs state part goes every turn.
- `owner_emails` (row 6), `keeper` (row 7), `send_file` (row 8; never on Anvil, which gets no such line).

Flow:
- `run_job` still renders every block. The backend rebuilds the list (`Backends::turn_inject_blocks(backend, cid)`) and calls `dedupe_inject(prompt, blocks, resumed, last, backend)`.
- Resume signal:
  - claude: the final `resumed` in `claude::run::run_turn`, false on no id, cold cache or rollover. A rejected stale resume retries with the unstubbed prompt.
  - Anvil: `!(force_new || fresh) && session_warm` in `harness_turn.rs`.
- A block is stubbed only when its sha256 equals its entry in the rollover state's `inject_hash` (`name=hash;...`; `claude_rollover.json`, `harness_rollover.json`). A changed block goes whole.
- A turn that compacted (claude `compact_boundary`, Anvil compaction notice, `!compact`) records no hash, so the next turn sends every block whole.
- Log: INFO `op=turn.inject.stubbed backend=claude|anvil blocks=<names>`. `op=turn.inject` (logged before the backend acts) still lists every block.
- Unchanged: agy, grok, codex always get the full prompt; sub-agents never get these blocks. No config key; the compaction reset replaces the planned refresher.

| # | Block | Source | Trigger | Switch |
|---|---|---|---|---|
| 1 | Memory suffix: carry-over, recall, repo map | `runner.memory_suffix` | each turn | not checked |
| 2 | Goal, gates and preferences, plus the marker contracts | `Goals::turn_blocks`, `preference.rs` | thread has a repo | not checked |
| 3 | `[Multi-item request ...]` | `multi_item.rs` `HEADER`, `maybe_inject_at` | prompt lists several tasks | `multi_item_plan` |
| 4 | `[Workspace: ...]` | `thread_settings.rs` `prompt_line` | in-place thread | thread setting |
| 5 | `[This turn: full suite and builds ...]` | `rule_check.rs` `suite_gate_line` | repo-bound turn | none |
| 6 | Owner-email line | `owner_emails.rs` `prompt_line` | owner emails set | none |
| 7 | Keeper hint | `keeper/api.rs` `PROMPT_LINE` | keeper up | none |
| 8 | `<send_file>` hint | `send_file::prompt_with_line` | non-Anvil backend | none |
| 9 | Output schema | `output_schema.rs` `block` | `!output-schema` set | per thread |
| 10 | External tree changes | `tree_watch.rs` `external_change_block` | files changed outside the thread | none |
| 11 | `[Skill hint]` | `skill_hint.rs` | owner asks for a skill | `skill_hint` |
| 12 | Rules fold plus language anchor | `jobs.rs` new-thread path (`Injected::fold`), `clear::reply_language_directive` | new thread | none |
| 13 | `[Marker feedback ...]`: moved to a button, [owner-pressed](#owner-pressed-never-automatic) | `marker_feedback.rs` | - | - |
| 14 | `[Memory review]` nudge: moved to a button, [owner-pressed](#owner-pressed-never-automatic) | `memory_tool.rs` `NUDGE_BODY` | - | `memory_nudge_interval` |

Not traced:
- Path rules (`path_rules.rs` `HEADER`, used by `sloppy_guard::touched_rules`).
- The gate note in the held-message flush (`held_message::flush_prompt`).

## Tool refusals carrying instructions
- R4/R5/R6 (`rule_hook.rs` `deny_reason`, `rule_text`). One refusal may combine several rules.

## Extra turns after a turn ends
At most one per finish, picked by `next_turn.rs` `PRIORITY`: Goal > Auto > Continue > Chain.
- Goal loop: `goal.rs` `GOAL_LOOP_PROMPT` / `GOAL_START_PROMPT`.
- Auto-chip: `auto_chip.rs` `REMIND_PROMPT`, `cards::multi_prompt`.
- Continue nudge: `dispatch/commands.rs` `CONTINUE_NUDGE_PROMPT`.
- Follow-up chain: `jobs/followup.rs` `NUDGE`, `REPORT_WHEN_READY`, `NOT_WORKING_YET`.
- Others: policy resume (`jobs.rs`), Anvil idle retry (`harness.rs` `IDLE_RETRY_PROMPT`), held flush.

## Owner-pressed, never automatic
- Feedback and sync-docs buttons (`llm_feedback::card`, `post_turn.rs`).
- Turn-end card (`jobs.rs` `Jobs::post_turn_end_card`, design step 3 B, 2026-12-07), posted after the reply and its cards, before the owner ping; one `ActionRow`, `DeleteButton::Reply`. A goal-loop turn (`is_loop_turn`) posts none: INFO `op=marker_feedback.card outcome=skipped reason="goal loop turn"` and the pending feedback is dropped.
  - Row 13 "fix markers" (`marker_feedback::CUSTOM_ID` = `saengharness:markerfix:run`, kind `markerfix`): when the reply had an unreadable GATE / PREFERENCE / GOAL line, a rejected `SAENGHARNESS_OUTPUT` line, or a failed `SAENGHARNESS_MEMORY` write. Content line names the markers (`GATE`, `OUTPUT`, `MEMORY`, ...). Its turn text = `marker_feedback::block` (HEADER, `- got:`/`expected:` pairs, FOOTER), then the memory failure note (`MemoryUi::take_failures`: `FAILURE_HEADER`, one JSON line each, `MARKER_FORMAT`). Failed memory writes go in this button, not the review one. The text is stored in `cards` (kind `markerfix`, 14 days) by the notice's message id (`marker_feedback::store` / `stored`), never in the custom id. INFO `op=marker_feedback.card outcome=posted markers=..`; a failed store is ERROR (the button then answers nothing).
  - Row 14 "review memory" (`memory_tool::REVIEW_KIND` = `memreview`): on the owner message turn where the nudge was due (`MemoryUi::review_due`, same `memory_nudge_interval` count). Harness backends: `saengharness:memreview:tool`, turn text `memory_tool::NUDGE_BODY`; the harness hook (`memory_tool::review_nudge`) appends `NUDGE_GATE` on that turn only and marks it a review turn. CLI backends: `saengharness:memreview:marker`, turn text `memory::curated::NUDGE` (delete rule and marker form included); `run_job` marks a prompt holding `[Memory review]` a review turn (`MemoryUi::review_turn`). INFO `op=memory_nudge.button outcome=offered`.
  - A failed send: WARN `op=marker_feedback.card ... next="buttons not offered; the feedback is dropped"`.
  - Click: `router.rs` `marker_fix` / `memory_review` then the shared `start_bot_turn` (also used by sync-docs): `Turn{kind: Bot}` on the dispatcher, then only the clicked button is disabled; a dropped turn acks and leaves it enabled. Logs `op=marker_feedback.button|memory_nudge.button outcome=started|dropped|skipped`.
  - Count reset: CLI = `MemoryTurns` counter (reset when due and by any marker write); harness = `turns_since_memory` over `<session dir>/main.json`, reset by a `memory` call or a pressed review (its `[Memory review]` tag in history); an unpressed harness button comes back next turn.
- Verify-gate red notice (`held_notice`).
- Rule-check notice.

## Observed problem and redesign candidates
Chosen order: D (built 2026-12-07, layout above), A (built 2026-12-07 for claude and Anvil, [once per session](#once-per-session-claude-and-anvil-design-step-2)), B (built 2026-12-07, [owner-pressed](#owner-pressed-never-automatic)), then C (not built). See [designs/prompt-injections](designs/prompt-injections.md).
Symptom: 5-14 blocks reach the model next to the owner's task. The task competes with standing procedure text, and the model drops steps.

Candidates:
- A. Move static blocks into the system prompt or rules once per thread, and inject only per-turn deltas. Covers 2, 5, 6, 7 and 8.
- B. Turn optional procedures into owner-pressed buttons, as sync-docs now is. Candidates: 13 and 14.
- C. One budget per turn: a cap on injected chars, with a priority order and a log line naming the dropped blocks.
- D. Gather every block under one `[Harness context]` section after the owner's text, separated from the task.

Measure first: `run_job` logs one INFO line per turn after assembly (`jobs.rs` `Injected`): `op=turn.inject job=.. channel=.. blocks=<names in order> chars=<total injected chars> owner_chars=<owner text chars> sizes=<name:chars,...>`. Names are rows 1-12 above (`memory`, `goals`, `multi_item`, `workspace`, `suite_gate`, `owner_emails`, `keeper`, `send_file`, `output_schema`, `tree_watch`, `skill_hint`, `rules_fold`; `jobs.rs` `BLOCK_ORDER`); only blocks with text are listed, in render order. Size = chars of the block text (separators and the two headings not counted); `rules_fold` = folded rules + anchor. No block content is logged.
