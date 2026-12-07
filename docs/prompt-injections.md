# Prompt injections inventory

Owner 2026-12-07: many instructions reach the LLM in one turn, and it often finishes only some of them. This page lists every automatic injection point, so a redesign starts from one list. Update it whenever an injection is added, removed or moved.

The automatic sync-docs refusal was removed on 2026-12-07 and replaced by a post-turn button ([sync-docs](sync-docs.md)).

## Turn-start blocks (stack in one turn)
All are built in `crates/bot/src/jobs.rs` `run_job` (~2130-2370) and added to the owner's message in the order below.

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
| 12 | Rules fold plus language anchor | `jobs.rs` new-thread path, `clear::reply_language_directive` | new thread | none |
| 13 | `[Marker feedback ...]` | `marker_feedback.rs` | last reply had a bad marker line | none |
| 14 | `[Memory review]` nudge | `memory_tool.rs` `NUDGE_BODY` | every Nth owner turn | `memory_nudge_interval` |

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
- Verify-gate red notice (`held_notice`).
- Rule-check notice.

## Observed problem and redesign candidates (not built)
Chosen order (proposed, awaiting owner approval): D, then A, B, C. See [designs/prompt-injections](designs/prompt-injections.md).
Symptom: 5-14 blocks reach the model next to the owner's task. The task competes with standing procedure text, and the model drops steps.

Candidates:
- A. Move static blocks into the system prompt or rules once per thread, and inject only per-turn deltas. Covers 2, 5, 6, 7 and 8.
- B. Turn optional procedures into owner-pressed buttons, as sync-docs now is. Candidates: 13 and 14.
- C. One budget per turn: a cap on injected chars, with a priority order and a log line naming the dropped blocks.
- D. Gather every block under one `[Harness context]` section after the owner's text, separated from the task.

Measure first: `run_job` logs one INFO line per turn after assembly (`jobs.rs` `Injected`): `op=turn.inject job=.. channel=.. blocks=<names in order> chars=<total injected chars> owner_chars=<owner text chars> sizes=<name:chars,...>`. Names are the 14 rows above (`memory`, `goals`, `multi_item`, `workspace`, `suite_gate`, `owner_emails`, `keeper`, `send_file`, `output_schema`, `tree_watch`, `skill_hint`, `rules_fold`, `marker_feedback`, `memory_nudge`); only blocks that added text are listed. Size = char-count delta of the prompt across that step, so separators count and `memory_nudge` also covers failed memory-marker feedback from `before_turn`. No block content is logged.
