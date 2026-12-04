# Design — an action the owner's message orders still gets its card in an unattended orchestrator turn

Status: built 2026-12-03 (owner gate: option 2; approved, drift review passed). Amends
[task-unattended-approvals](task-unattended-approvals.md) FR-002 for owner-ordered actions only.

## Evidence (measured 2026-12-03)

- Thread `TH36`, job `0019adb9`, orchestrator turn. Owner message: `push main ของ
  C:/1/Wrapper/Demo Project แล้วลบ worktree ...`.
- `traces/job_0019adb9.jsonl`: `git -C "C:/1/Wrapper/Demo Project" push origin main` returned
  `[NO_DECISION] {"status":"approval_timeout","cause":"unattended","key":"shell:push_main_non_solo-a1a89421f11d","waited_s":0}`;
  no card was posted.
- Cause (confirmed): `config.toml` `[orchestrator] bypass_approval_wait = true` (default) makes
  `bot::harness::approval_env` send `SAENGHARNESS_APPROVAL_MODE=unattended` for an orchestrator owner
  turn; `harness::approval::Gate::ask` (~431) answers every ungranted key with `NO_DECISION`
  before any card. Working as designed, but the owner explicitly ordered that very action.
- The bot already classifies owner-prompt words: `common::rule_hook` `ASKED_PUSH`
  (`push|reset|deploy|พุช`), `ASKED_COMMIT`.

## Goals

- G1: in an orchestrator owner turn with the bypass on, a guarded action whose kind the owner's
  message orders posts its normal approval card and waits (attended behavior for that key only).
- G2: every other ungranted action in that turn keeps `NO_DECISION cause unattended` (bypass
  unchanged).
- G3: the owner's words never grant anything: the card still needs the owner's click; a
  rejection or timeout behaves as today.

## Non-Goals

- No word-based auto-approval. No change to guards, kinds, keys, grants, `merge_main`, model
  cards, or to non-orchestrator turns.
- No natural-language intent parsing beyond the existing word regexes.
- `shell:force_push`, `shell:symbolic_ref`: not mapped (an order to "push" is not an order to
  force-push); they stay bypassed.

## Design

### Bot side (decides, once per turn)

- `crates/common/src/rule_hook.rs`: `pub fn ordered_kinds(owner_prompt: &str) -> Vec<&'static str>`
  from one table:
  - push words (`push|pushes|pushed|pushing|พุช`): `shell:push_main_non_solo`
  - deploy words (`deploy|deploys|deployed|deploying|deployment|ดีพลอย`): `shell:deploy`
  - reset/rebase words (`reset|resets|resetting|rebase|rebased|rebasing`): `shell:main_rewrite`
  Reuses the existing `asked()` builder (whole English words, Thai anywhere). `ASKED_PUSH` stays
  as it is (R5 uses it).
- `crates/common/src/approval.rs` (proto): `pub const ORDERED_KINDS_ENV: &str =
  "SAENGHARNESS_APPROVAL_ORDERED";` comma list.
- `crates/bot/src/harness.rs` `approval_env(settings, grants, kind, mode, owner_prompt)`: when
  `bypass` is true, also emits `ORDERED_KINDS_ENV = ordered_kinds(owner_prompt).join(",")` and logs
  INFO `op=orchestrator.approval ordered=<list>`; otherwise the env is absent. The owner prompt is
  the same text the turn writes to `rule_hook.json` (`harness_turn.rs` already has it for
  `write_context`); the caller passes it.

### Harness side (applies it)

- `harness::approval::Settings.ordered: Vec<String>` from `ORDERED_KINDS_ENV` (invalid entries
  dropped with WARN, like `parse_keys`).
- `Gate::ask`, unattended branch: `if !attended && !settings.ordered_covers(key)` keeps today's
  `NO_DECISION`; when covered it logs INFO `approval: owner-ordered, asking` `{key, tool, kind}` and
  falls through to the normal card path (request, wait `approval_timeout_s`, decision).
- `ordered_covers(key)`: the key's kind = the key minus its `-<12 hex>` suffix
  (`shell_guard::approval_key` format), compared with each entry exactly.
- Cache rules unchanged: a grant or refusal in the turn cache still wins first.

## Implementation plan

1. `crates/common/src/rule_hook.rs` `ordered_kinds` + table; tests in `crates/common/tests/rule_hook.rs`:
   `ordered_kinds_maps_push_deploy_reset` (English + Thai), `ordered_kinds_ignores_substrings`
   (`pushover`, `prebase` → empty), `ordered_kinds_never_lists_force_push`.
   Verify: `cargo test -p common --test all rule_hook::ordered_kinds`.
2. `crates/common/src/approval.rs` `ORDERED_KINDS_ENV`; `crates/bot/src/harness.rs`
   `approval_env` fifth argument + env + log; caller in `crates/bot/src/backends/harness_turn.rs`.
   Tests in `crates/bot/tests/backends.rs` / `approval_card.rs` (where the existing
   `approval_env` tests live): bypass + `push main` prompt → env `shell:push_main_non_solo`;
   bypass off or Direct mode → env absent. Verify:
   `cargo test -p bot --test all approval_env`.
3. `crates/harness/src/approval.rs` `Settings.ordered`, `ordered_covers`, `Gate::ask` branch.
   Tests in `crates/harness/tests/approval.rs` next to
   `an_unattended_dangerous_command_does_not_run_and_is_not_struck`:
   `an_owner_ordered_key_asks_even_unattended` (request file written, approve → runs),
   `an_unordered_key_stays_no_decision_with_ordered_set`,
   `an_owner_ordered_key_rejected_does_not_run`. Verify:
   `cargo test -p harness --test all approval`.
4. Docs: this design's amendment noted in `docs/designs/task-unattended-approvals.md` (FR-002
   exception line), `docs/orchestrator.md` (unattended approvals section),
   `docs/harness.md` (approval env list), `assets/roles/orchestrator.md` and
   `assets/skills/role-orchestrator/SKILL.md` (one line: an action the owner's message orders gets
   a card even with the bypass on; English).

Verification for the whole change: the three commands above,
`cargo xtask gate --only check-lang`.

## Risks

- A word that only mentions push ("don't push yet") still opens the card: the owner sees a card
  and rejects it; nothing runs without a click. Accepted (cards are cheap, grants are not).
- The turn then waits up to `approval_timeout_s` on that card, like any attended turn.
- Work split: steps 1-2 (common + bot) and step 3 (harness) touch disjoint files but share
  `ORDERED_KINDS_ENV`; one coder item keeps the contract in one diff.
