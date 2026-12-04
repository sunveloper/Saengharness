# Design — delete the `!lead` (Dev Lead / EGM) feature (TODO O.M8)

Status: proposed 2026-12-04. Owner order: delete the whole feature (code, tests, docs, help lines,
`[lead]` config keys). Supersedes D7 of [orchestrator.md](../orchestrator.md#design-record) (one
release with a retirement notice, then delete): the owner chose direct deletion.

## Goals

- G1: `!lead` is gone: no command, card, click route, dispatch loop, `SAENGHARNESS_DISPATCH`
  marker, lead worktree lanes, `lead_add_repo` host tool, EGM drift/goldfish loop in the bot.
- G2: everything only `!lead` used is gone too (decisions D1-D4); everything the orchestrator,
  goals, jobs, budget or the harness still use stays.
- G3: the build, `cargo xtask gate` and the touched tests stay green; DB migrations keep working
  on an existing database.
- G4: docs state only what is true after the change.

## Non-Goals

- No migration that drops the `lead`, `lead_model`, `lease` tables or columns (history is never
  deleted: tables go inert; the migration chain and its SQL text stay byte-identical).
- `assets/egm/` (10 personas, LICENSE, NOTICE) and `docs/third-party-notices.md` stay: the
  harness embeds the personas (`crates/harness/src/brief.rs`) for the orchestrator's reviewer.
- No change to the orchestrator's behaviour except dropping its `!lead` special cases.
- No full-suite regression hunt beyond the two pre-existing failures named under Verification.

## Decisions (owner may revise any)

- D1 `lease` and `receipt` modules: delete with their tests, dashboard "🔒 repo lease" field and
  lifecycle wiring. Reason: `Leases::acquire` and `receipt_summary` are called only from `lead/`.
  The `lease` table SQL (`lease::SCHEMA`) moves to a named const in `lib.rs` (migration text
  unchanged).
- D2 Lead-only helpers die: `budget::sub_channel_id` (keep `thread_key` and `SUB_CHANNEL_BASE`,
  `claude/account.rs` uses the base), `goal::sub_goal_section`, `quota::{decide, LoopState,
  Action, limit_hint, MAX_BACKOFF_S}` and their tests, only when `git grep` shows no non-lead
  caller (`quota::parse_reset_time` stays).
- D3 `PendingJob.lead` and the ` [lead]` tag in `crates/memory` (`continuity.rs`) are removed
  with their tests and docs.
- D4 `storage_cleanup` keeps sweeping a leftover `lead-wt` directory through a private literal
  const (crash leftovers of old runs), documented as such; nothing else names the feature.
- D5 Gate kind `lead_design` is dropped from `orchestrator::phase::is_design_kind`; an open
  old `lead_design` gate row is left to expire unanswered.
- D6 Turn-end audit (enforcement layer 6, [orchestrator.md](../orchestrator.md)): `lead/audit.rs`
  goes with `lead/`; layer 6 is recorded as "not built, dropped with `!lead`".
- D7 Config: remove `[lead]` (`worktrees`, `goldfish_max`, `review_rounds`) and
  `[saengharness] sub_failure_cap` (read only by lead) from `config.example.toml`; the
  `LEAD_*` / `SAENGHARNESS_SUB_FAILURE_CAP` names join a new `RETIRED_LEAD` list in
  `crates/common/src/config/legacy.rs` so startup repair never re-adds them.
  `ANVIL_LOCAL_MAX_CONTEXT_TOKENS` stays when any non-lead code reads it (the coder greps first).

## Design

Delete whole (about 5000 source lines, 4700 test lines):

- `crates/bot/src/lead/` (audit, contract, extra_repo, goldfish, live, mod, parallel, progress,
  prompt, run, worktree), `crates/bot/src/lead_ui.rs`, `crates/bot/src/receipt.rs`,
  `crates/bot/src/lease.rs`.
- Tests: `crates/bot/tests/lead_*.rs`, `lead_env/`, `receipt.rs`, `lease.rs`,
  `fixtures/components/lead.json`; root `tests/smoke_lead*.rs` (5 files).
- `docs/lead.md` (facts still true for the orchestrator move into `docs/orchestrator.md` first).

Edit (remove the lead branch, keep the rest):

- `crates/bot/src/lib.rs`: drop `mod lead`, `lead_ui`, `receipt`, `lease`; keep `MIGRATIONS` order
  and bytes: `lead::SCHEMA`, `lead::PHASE_SCHEMA`, `lead::extra_repo::SCHEMA`, `lease::SCHEMA`
  become named `const`s in `lib.rs`.
- Routing: `dispatch.rs` (`SHORTHANDS`, `COMMANDS` `!lead`), `dispatch/commands.rs` (`lead`
  field, `lead_card`, `lead_approve`, kill backoff), `router.rs` + `router/clicks.rs` (lead
  card kind), `gate_card.rs` (`approve_design`, `ApproveError`).
- Runtime: `backends.rs` + `backends/harness_turn.rs` (`lead` field, `with_lead`,
  `SAENGHARNESS_LEAD_REPO_SCOPE`), `jobs.rs` (`RunBackend::lead`, `lead_turn`, contract
  injection, dispatch loop; the coder re-reads each hook so memory-marker and repair-turn steps
  stay), `lifecycle/wiring.rs`, `lifecycle.rs` + `dashboard.rs` (lease wiring/field),
  `live_progress/sub_agents.rs` (lead worker card), `storage_cleanup.rs` (D4),
  `session/transcript.rs` (`[DEV LEAD MODE` prefix; the transcript test repoints to a literal),
  `orchestrator.rs` (`mode` loses its `lead` parameter), `orchestrator/phase.rs` (D5), `budget.rs`,
  `goal.rs`, `quota.rs` (D2), `src/harness_builtins.rs` (`LeadRepoTool`), `crates/memory` (D3).
- Config and checks: D7; `xtask/src/check_runtime.rs` (`ALLOWED` entry for `lead/audit.rs`, array
  size 8 to 7), `xtask/coverage-baseline.json` (`lead/live.rs` entry); `assets/help.md` +
  `assets/help.en.md` (the `!lead` lines, twins).
- Tests outside `lead_*`: `all.rs` (both crates) mod lines; `commands.rs`, `backends.rs`,
  `components.rs`, `i18n.rs`, `dispatch.rs`, `gate.rs`, `orchestrator_phase.rs`,
  `orchestrator_mode.rs`, `budget.rs`, `goal_marker.rs`, `session_transcript.rs`,
  `live_progress_sub_agents.rs`, `dashboard.rs`, `lifecycle.rs`, `smoke_git_runner.rs`,
  `smoke_harness_providers.rs`, `smoke_orchestrator_phase.rs`, `quota.rs`, memory
  `continuity.rs`/`memory_inject.rs`. A test of lead-only behaviour is deleted; a test that also
  covers shared behaviour is edited (never weakened); `agy_rename.rs` / `anvil_rename.rs` stay.
- Docs: every page that states a lead fact (inventory in the Implementation plan, item W3), the
  `docs/smoke-checks.md` rows of the deleted smokes (marked retired, not deleted), README row,
  `AGENTS.md` EGM bullet (link moves to `docs/orchestrator.md`), `TODO.md` O.M8 (ticked, text
  rewritten to "deleted directly").

## Implementation plan

Notebook items; W1 and W3 run in parallel (disjoint files), W2 after W1 is merged.

- W1 (coder, own worktree) bot crates + root src/tests + memory + xtask + help twins:
  everything under Design except config and docs. One commit; it must compile and pass the touched
  tests as one unit. Files: `crates/bot/**`, `crates/memory/**`, `src/harness_builtins.rs`,
  `tests/**`, `xtask/src/check_runtime.rs`, `xtask/coverage-baseline.json`, `assets/help.md`,
  `assets/help.en.md`.
- W2 (coder, after W1 merged) config: `config.example.toml`, `crates/common/src/config/legacy.rs`
  (`RETIRED_LEAD`, wired into `retired()`), `crates/common/tests/config_getters.rs` and any common
  test naming a lead key, `docs/config.md`. Test: a retired lead key is never re-added by repair,
  and the keys no longer resolve.
- W3 (coder, parallel with W1) docs: delete `docs/lead.md` after moving still-true facts into
  `docs/orchestrator.md` (D7 text, layer 6 per D6, `mode` and phase text, gate kinds),
  `docs/smoke-checks.md`, `docs/dev-scripts.md`, `docs/dispatch.md`, `docs/budget.md`,
  `docs/lease.md`, `docs/receipt.md` (delete both), `docs/lifecycle.md`, `docs/dashboard.md`,
  `docs/storage-cleanup.md`, `docs/gate.md`, `docs/goal.md`, `docs/i18n.md`, `docs/progress.md`,
  `docs/multi-item.md`, `docs/process.md`, `docs/runner.md`, `docs/session.md`, `docs/agy.md`,
  `docs/architecture.md`, `docs/continuity.md`, `docs/memory-inject.md`, `docs/curated-memory.md`,
  `docs/claude-accounts.md`, `docs/claude-api.md`, `docs/grok.md`, `docs/harness.md`,
  `docs/opencode-go.md`, `docs/worktrees.md`, `README.md`, `AGENTS.md`, `TODO.md`. History pages
  (`done-log*.md`, `spikes.md`, `agent-lessons.md`, `designs/*`) are left as they are except
  links to `docs/lead.md`, which are repointed or unlinked.
- Drift review after all merges (reviewer, `DRIFT`).

## Verification

- `git grep -nIE '!lead|crate::lead|bot::lead|lead_ui|LEAD_|DEV LEAD|lead-wt'` leaves only: the
  D4 literal, `docs/done-log*.md`, `docs/spikes.md`, `docs/agent-lessons.md`, `docs/designs/*`,
  TODO done-history, the migration `UPDATE lead` statements and `agy_rename.rs`/`anvil_rename.rs`.
- `cargo check --workspace --tests` exits 0; no new warning.
- `cargo test -p bot --test all` filters of every touched module, `cargo test -p saengharness
  --test all <touched smoke/modules>`, `cargo test -p common --test all config_`,
  `cargo test -p memory --test all continuity`, `cargo test -p xtask`.
- Existing-DB check: `cargo test -p bot --test all agy_rename anvil_rename` plus a test that
  opens a store through `MIGRATIONS` and finds the inert `lead`, `lead_model`, `lease` tables.
- Once at the end, on the merged tree: `cargo xtask test --all`. Known failures that predate this
  change and are not caused by it: `tools_agents::brief_keys_are_schema_properties_and_nested_brief_is_an_alias`
  (global `PARENT` leak in the full harness run) and `diag_cli::procs_flags_a_marked_child_and_clears_when_it_ends`
  (fails when run under a live bot). `lead_contract::contract_paths_use_the_app_package` is deleted
  by this change.
- Pre-commit `cargo xtask gate` passes on every commit.
