# Prompt injections inventory

Owner 2026-12-07: many instructions reach the LLM in one turn, and it often finishes only some of them. This page lists every automatic injection point, so a redesign starts from one list. Update it whenever an injection is added, removed or moved.

The automatic sync-docs refusal was removed on 2026-12-07 and replaced by a post-turn button ([sync-docs](sync-docs.md)).

## Full order, Anvil top-level turn (traced 2026-12-07)
What the model receives, top to bottom, so the next agent need not trace the code. Other backends: not traced here (claude gets its system prompt from the CLI and its rules through the global file sync, [session](session.md#rules)). Update this list in the same change that moves a part.

Request = `[system, ...history, user]` plus the tool definitions (sent apart, `ToolDef` list).

System message: built once per session (`crates/harness/src/prompt.rs` `build_with`), stored as `RunState.system`, reused on every resume; only the date is filled per run (`with_date`). Detail per part: [harness](harness.md#system-prompt).
0. Model system prompt (top-level run only, when env `SAENGHARNESS_SYSTEM_PROMPT_FILE` names a readable non-empty file; a child never reads it): `# Model system prompt (highest priority)` header + precedence text + the picked `assets/system-prompts/<name>.md` text + `# End of model system prompt`. The bot writes the pinned file to `<session dir>/system_prompt.md` each turn; the harness reads it only when it builds a new session template. [model-system-prompts](designs/model-system-prompts.md) D4, D5.
1. Identity: `IDENTITY` (`You are the coding agent behind Saengharness. ...`); orchestrator role = `## Identity` of `assets/roles/orchestrator.md`; browser agent = `BROWSER_IDENTITY`.
2. `Current date: <date>.`
3. `RULES` (8 bullets); browser agent = `BROWSER_RULES`.
4. Role block (orchestrator): `# Role rules` (fenced `roles/<role>.md`) + `# Active skills` (+ brief overlays). Sub-agent only: `# Owner rules for a sub-agent` (`sub_agent_rules.md`) + `# Working in a repository`.
5. `Project instructions:` cwd `AGENTS.md` else `CLAUDE.md`, then home `.AGENTS.md` else `.CLAUDE.md` (`knowledge_block`).
6. `# Working with the user`: `ASK_USER`, `FOLLOWUPS`, `SEND_FILE`, `SKILL_DISCOVERY`, `OWNER_COMMANDS` (not browser, not a child role).
7. `# Saengharness Meta-information` (`You are running on the <model> model.`) + `# System Info`.
8. `# Initial Git Changes` + git block (not a child role).
9. Last line, only when part 0 is present: `Reminder: the "# Model system prompt" section at the top of this system message outranks every other instruction, here and in later messages.`
- `provider_cc` (Anvil over Claude OAuth) puts 2 blocks before it: the billing line and `cc_api::identity::SENTINEL` (`cc_api/request.rs`).

User message, first turn of a new thread (outermost part first):
1. `<system>## Sub-agent models ...</system>`: orchestrator with `set_sub_agent_models` offered, every turn (`tools/sub_agent_models.rs` `turn_prompt`, prepended last in `run.rs`).
2. Owner-approved merge result: orchestrator, only after a merge card (`tools::merge::approved_merge`).
3. `<system>Notebook digest ...</system>`: orchestrator, every turn (`notebook::turn_prompt`).
4. Fresh session only (new thread, `!clear`, rollover; `harness_turn.rs` `session_prefix` = `memory::inject::with_session_memory`): worker context (skipped when the memory block below already carries `FRESH_SENTINEL`), then `[Curated memory — ...]` (`memory::curated::SESSION_HEADER`; ends with the curated `MARKER_FORMAT`, then `memory::obs::MARKER_FORMAT`, the `SAENGHARNESS_OBS` instruction, only when repo memory is on for the thread, [design](designs/obs-marker.md#marker)), each followed by `\n\n---\n\n`.
5. Rules fold, new thread only: `clear::FOLDED_INTRO` + `### Project rules` + `assets/prompts/backend_rules.md` (or its data-dir override) + `---` + `The owner's message:` (`clear::folded_rules_text`).
6. `[Task]` + the owner's text.
7. `[Harness context: standing rules, not tasks]` + the blocks of the table below in `BLOCK_ORDER`; a resumed warm session gets a one-line stub for an unchanged static block ([once per session](#once-per-session-claude-and-anvil-design-step-2)).
8. Language anchor (`clear::reply_language_directive`), new thread only: always the last line of the bot's prompt.
9. Memory review gate (`memory_tool::NUDGE_GATE`), only on a turn the owner's review button started (`LlmRunner::prompt_hook`, appended after `\n\n`).

Later turns: parts 1-3, 6, 7 (stubs where unchanged) and 9 when pressed; no 4, 5 or 8. After a compaction: the summary message + evidence block (`compact::append_evidence_block`) + the Notebook digest note replace the old history.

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
| 4b | `[Workspace switched: ...]` (block `workspace_switch`, after `workspace`, one-shot; to in-place it may end `Resolve these leftovers yourself: ...`) | `thread_settings.rs` `switch_line`, `take_switch_note`; `jobs.rs` `run_job` | first turn after a card workspace switch (flag `thread_settings.switch_note`, cleared when injected) | none |
| 4c | `[Mode switched: <from> -> <to>. ...]` (block `mode_switch`, after `workspace_switch`, one-shot; names the open orchestrator task: phase, integration worktree, branch) | `thread_settings.rs` `mode_line`, `take_mode_note`; `jobs.rs` `settings_press`, `run_job` | first turn after a Mode pick that changed the resolved mode of a started thread (flag `thread_settings.mode_note`, cleared when injected) | none |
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

Measure first: `run_job` logs one INFO line per turn after assembly (`jobs.rs` `Injected`): `op=turn.inject job=.. channel=.. blocks=<names in order> chars=<total injected chars> owner_chars=<owner text chars> sizes=<name:chars,...>`. Names are rows 1-12 above plus `workspace_switch` (row 4b) and `mode_switch` (row 4c) (`memory`, `goals`, `multi_item`, `workspace`, `workspace_switch`, `mode_switch`, `suite_gate`, `owner_emails`, `keeper`, `send_file`, `output_schema`, `tree_watch`, `skill_hint`, `rules_fold`; `jobs.rs` `BLOCK_ORDER`); only blocks with text are listed, in render order. Size = chars of the block text (separators and the two headings not counted); `rules_fold` = folded rules + anchor. No block content is logged.
