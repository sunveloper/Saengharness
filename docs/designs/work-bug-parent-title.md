# Bug child: parent reduced to its title (`!work now`, auto loop)

Owner 2026-12-08. Status: implemented.

## Goals
- A bug child card that carries its own details sends the parent to the LLM (prompt) and to Discord
  (`WI-<id>-details.txt`) as **title only**: id, type, state, title. The parent's description, repro
  steps, system info, acceptance criteria and comments are dropped.
- Reason: the parent (PBI/Feature) is often already delivered (`Done`); its full text makes the
  model re-implement or "fix" finished work.
- The prompt states that the parent is background only, may already be delivered, and that the
  model checks the current code for the bug first (reproduce / locate) before editing.
- A child with no details at all keeps today's behaviour: parent sent in full.

## Non-Goals
- No change to which cards `!work now` fetches (`fetch_work_plan`, `approval_groups`): a bug
  assigned to the owner in the current sprint is already listed whatever `auto_creator` says
  (`work::pick(.., forced=true)` checks only `done_state`; confirmed in code 2026-12-08).
- No change to the automatic loop's pick rule (`AZDO_AUTO_STATES` + `AZDO_AUTO_CREATOR`).
- No new config key.

## Design
- One resolver in `crates/bot/src/work/prompt.rs`:
  - `child_has_details(item, comments) -> bool`: any of `repro_steps`, `system_info`,
    `acceptance_criteria` non-blank, or any comment (Discussion) with non-blank text.
  - `is_bug(item) -> bool`: `work_item_type` contains `bug`, case-insensitive (`Bug`, `AXONS Bug`).
  - `parent_title_only(children: &[(WorkItem, Vec<Comment>)]) -> bool`: non-empty, and **every**
    child is a bug with details. One child without details (or a non-bug child, e.g. a `Task`
    whose text lives in the PBI) = parent in full, as today.
- `parent_title_block(parent)`: `<parent_work_item>` with `Id`, `Type`, `State`, `Title` only.
- Callers (all read the one resolver):
  - `details_file(parent, parent_comments, children)`: title-only = parent section shows type,
    state, title; no fields, no parent comments; header line notes `parent: title only`.
  - `group_prompt` (approved `!work now` group): title-only = `<work_item>` built from
    `parent_title_block`, parent comments omitted, plus the context rule below.
  - `impl_prompt` + `assess_prompt` (one card with a parent, auto loop): same rule with the one
    card as the only child.
- Context rule (English, appended when title-only):
  `The parent work item is shown by title only: it is background, and its own work may already be delivered. Implement only what the child bug cards state. Before changing code, locate the failing path and confirm the bug still exists on the base branch (read the code, reproduce or write a failing test); if it is already fixed, use the SAENGHARNESS_ALREADY_DONE line.`
- `UNTRUSTED_NOTE` tag list unchanged (parent tag still present when a parent block is sent).
- Log: INFO `work: parent reduced to title` `parent=<id> children=[..]` once per prompt build in
  `work.rs` callers (no text logged).

## Implementation plan
1. `work/prompt.rs`: `is_bug`, `child_has_details`, `parent_title_only`, `parent_title_block`;
   wire into `details_file`, `group_prompt`, `impl_prompt`, `assess_prompt`.
2. `work.rs`: INFO log at the prompt/details build sites (`run` round 0 files, group prompt,
   approval card post) when `parent_title_only` holds.
3. Tests in `crates/bot/tests/daily_work.rs`:
   - bug child with repro steps: prompt and details file hold parent title, not parent
     description; prompt holds the context rule.
   - bug child with only a comment: same (comments count).
   - bug child with no fields, no comments: parent description present (today's behaviour).
   - `Task` child with acceptance criteria: parent description present.
   - group with one bug-with-details + one bug-without: parent in full.
4. Docs: `docs/daily-work.md` (Prompts + `!work now` card file), this design's status.

## Verification
- `cargo test -p bot --test all bug_parent` (new tests; `daily_work.rs` is a module of the one
  aggregated target `all`).
- `cargo test -p bot --test all daily_work` (existing ones still pass).
