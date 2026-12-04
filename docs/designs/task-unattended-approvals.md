# Orchestrator unattended approvals

Status: approved 2026-12-03 (owner: default on; key renamed to bypass_approval_wait); W1 code in the same batch. Trigger: Discord thread `TH31`. Owner revision: use a default-on orchestrator config switch, not a per-task choice on the design card.

## Evidence

- The thread had 4 distinct `shell:full_shell_form-*` requests and 2 `models:*` requests (`coder`, `reviewer`). The 3 `session` decisions match 3 stored grants under the same `base_sha`. The next prompt was for a different command; no grant-save failure was observed.
- All 4 shell requests came from the same R7 form check: Git in a batch with `cd` to another checkout. That category also covers commands the guard cannot safely resolve and locked config overrides. Do not grant the category. Use the terminal tool's `cwd` or `git -C` for the Git command in a separate call to an already-authorized checkout. This changes invocation form, not permission.
- Shell keys are `kind` plus the hash of redacted command text (`harness::shell_guard::ask_key`). `bot::approval_card::turn_grants` restores matching keys. Model choices use separate cards, never shell grants.
- `bot::harness::approval_env` maps owner and `!browser` turns to `attended`; other turns are already `unattended`. The harness checks existing grants first. In unattended mode, `Gate::ask` answers an ungranted action with `[NO_DECISION]` and `cause: unattended` without opening a card and without running the action. `set_sub_agent_models` was exempt from the card too; W2 (2026-12-03) reverses that: model cards always post, even unattended, ping the owner once per round and auto-apply the proposal after `approval_timeout_s`. The bypass never skips model cards.

## Goals and acceptance

- FR-001: `[orchestrator] bypass_approval_wait = true` by default. Read it per Anvil turn through the generated `keys::ORCHESTRATOR_BYPASS_APPROVAL_WAIT`; `false` restores the existing approval cards. No extra Discord opt-in.
- FR-002: With the switch on, an ordinary owner-message turn that runs the orchestrator role uses the harness unattended approval mode: no in-turn approval card appears and an ungranted action does not run. Model proposals are the exception (W2): they still post one card per role. A guarded shell action whose kind the owner's message orders (push, deploy, reset/rebase) is the second exception: it posts its normal card ([owner-ordered-approval](owner-ordered-approval.md)). Already-allowed actions and existing grants work as before. Any ungranted in-turn action produces 0 requests and 0 executions; the orchestrator finishes its independent work and names each essential action that did not run in its result, never as done.
- FR-003: The switch grants nothing. Direct Anvil, Claude, explicit `!browser` turns, child agents, pings and bot-generated turns keep their own mode. Policy guards, repo rules, design gates, role scopes, the ask-tier list, timeouts and the merge policy are unchanged; `[orchestrator] merge_main = "ask"` may still ask at handover. An explicit merge decision is not an in-turn approval.
- FR-004: The orchestrator's role instructions show the supported Git form before it tries a routine cross-checkout operation and explain `NO_DECISION` handling. Do not claim completion when an essential operation did not run.
- SC-001: Tests show `--agent orchestrator` with the key missing uses `unattended`; the same agent with `false` uses `attended` on an owner turn; `base3` and `!browser` keep `attended` on their interactive turns. Grants, ask-tier list, timeout and merge mode are unchanged. Existing harness tests cover no-card model proposals and no-execution for ungranted shell actions.

## Non-goals

- No blanket `Approve for session`, wildcard grant, implicit unlock of a tool bundle, or approval forged from an LLM prompt. No new permission for deploy, force push, rewriting protected branches, production access, or full suites/builds. An action already allowed by an independent policy remains allowed under that policy.
- No change to durable design, budget, verification, policy-strike or merge gates, Git hooks, role scopes, shell validation or grant lifetime. The switch removes in-turn waits, not every owner decision. `merge_main` may still ask at handover. Do not make `merge_main = "auto"` the default.
- No per-task store, new env variable, command parser, automatic rewrite of arbitrary shell strings, or unrelated approval-card UI change. To reduce `full_shell_form` prompts in interactive mode, use Git invocation guidance, not a parser exception.

## Design

1. **Mode selection.** Add one Boolean to `config.example.toml`: `bypass_approval_wait = true`. `backends::harness_turn` resolves its existing `Mode` before constructing the env and passes that same value to `harness::approval_env`. For `Mode::Orchestrator` + `TurnKind::Owner` + the switch, use `unattended`; other branches stay unchanged. Do not infer mode from a raw backend name or message text. Keep normal job-generated turns unattended even when the switch is off. Log the switched mode with existing tracing and the resolved agent/turn kind, without command args or secrets.
2. **Wait behavior.** Reuse `SAENGHARNESS_APPROVAL_MODE` as the sole handoff. Do not change `Gate::ask`, `request_tool`, model validation, `turn_grants`, ask-tier config or merge policy. Missing grants are not approvals. For a blocked action, finish other independent work; report the blocker and where any reviewed result was left. `!tool on` remains the explicit way to unlock an optional bundle if the task needs it. `bypass_approval_wait = false` restores owner-prompted in-turn approvals during an interactive task.
3. **Git guidance.** Add one line to the embedded orchestrator role and, if its merge/shell section repeats the same instruction, update the bundled `role-orchestrator` skill too. For an already-authorized checkout, use a separate Git call with target `cwd` or `git -C` rather than a `cd`/Git batch: the batch trips the full-shell-form guard. Preserve worktree, shell and repo checks; do not retry refused operations in another form to get around a policy decision.

## Implementation plan

1. **W1 — default-on switch and verification.** `config.example.toml`, `crates/bot/src/{harness.rs,backends/harness_turn.rs}`, `crates/bot/tests/{backends.rs,approval_card.rs}`. Write RED first: a default orchestrator owner turn currently yields `attended`, expected `unattended`. Cover disabled/default/direct/explicit browser and side-job behavior through the same argument and env seam. Add only the switch and early mode resolution. Re-run touched tests GREEN and `cargo check -p bot`.
2. **W1 — role and docs in the same change.** `assets/roles/orchestrator.md`, `assets/skills/role-orchestrator/SKILL.md`, `docs/{config,harness,orchestrator}.md`, `README.md`, `TODO.md`. Document the fallback `false`, the difference between bypassing a wait and granting a tool, the exact incident cause, and retained merge/design approval. Reuse existing role/prompt checks for a new behavior claim; no new shell-guard logic.
3. **Integration review.** Review the work item and final diff against FR-001–004 and SC-001. Update the checklist with measured results. Do not merge to `main` without the owner's order.

## Verification

- `cargo test -p bot --test all backends::approval_env_reaches_the_harness_per_turn_kind`.
- `cargo test -p bot --test all approval_card::approval_env_is_attended_only_for_owner_and_browser_turns` (or its replacement exact test name).
- Existing, unchanged harness coverage: `approval::an_unattended_dangerous_command_does_not_run_and_is_not_struck`, `sub_agent_models::sub_agent_models_unattended_still_asks_per_role_and_timeout_applies_the_proposal` (W2 replaced `..._posts_nothing`). The implementation touches no harness logic; no need to rerun unchanged suites under the current filter-only permission.
- `cargo check -p bot`; `cargo xtask check-config`. No full suite, build, deploy or production config write. No commit hook bypass.
- No test numbers in this doc: W1 code lands in the same batch and the measured results go to TODO.md W1.
- Constitution: timestamped worktree for edits, reviewer/integration checks, generated key, English backend prompts, bot i18n unchanged, test target `all` with exact filters, and one existing agent-mode resolver. No deviations.
