# Deploy gate before Code Review (`!work`, AzDO pipeline)

Owner 2026-12-08. Status: implemented 2026-12-08 (docs/daily-work.md step 8b).
Owner 2026-12-09: the fail and timeout rules were replaced by wait-until-green (no fail, no
timeout; a row leaves `deploying` only on a green containing build or `!work deploy <id>`).

Deviations: `minTime` = the oldest `deploying` row's arm time minus one day (the build is queued
by the push, before the row is armed); `git fetch origin` runs when `merge-base` cannot answer
(not a separate sha probe), at most once per poll; a `deploying` row left when the gate is turned
off goes to Code Review on the next poll.

## Goals
- After the bot merges a card's branch into the base branch and pushes it, the child cards stay
  `In Progress` until the AzDO pipeline (definition `2014` on the owner's project) has run the
  stage `Deploy Dev to Gitops Repo information` with result `succeeded` for a build that
  contains the merge.
- Only then, in ONE JSON-patch per child: `System.State` = `code_review_state`, and for bug
  children (`prompt::is_bug`) also `Custom.Fixedstatus` = `2-Ready to test` and
  `Custom.RootCauseValue` = `Coding Issue` (field ref names and values seen in the synced
  `azdo_board_items.fields_json` of `Bug` and `AXONS Bug` cards, 2026-12-08).
- Survives a bot restart; never blocks the poll loop or another card.

## Non-Goals
- No pipeline trigger, retry or approval from the bot (read-only on builds).
- No change to the commit, push or merge steps.
- `SAENGHARNESS_ALREADY_DONE` path (no new merge) keeps today's direct Code Review write.
- Field writes on non-bug children (`Task` lacks these fields; a PATCH would be rejected).

## Design
### AzDO calls (`work/azdo.rs`, read-only, existing PAT + retry/backoff)
- `builds_for(definition, branch, min_time)`:
  `GET {org}/{project}/_apis/build/builds?definitions=<id>&branchName=refs/heads/<base>&minTime=<iso>&queryOrder=queueTimeDescending&$top=20&api-version=7.1`
  -> `[{id, status, result, sourceVersion, queueTime}]`.
- `build_stage(build_id, stage_name)`: `GET .../_apis/build/builds/<id>/timeline` -> the record
  with `type == "Stage"` and `name` (or `identifier`) equal to the configured stage, case-
  insensitive; returns `{state: pending|inProgress|completed, result: succeeded|failed|canceled|skipped|..}`.
  No `Stage` match: fall back to a `Job` record with that name (classic/YAML naming differs).
- PAT needs `Build (Read)` in addition to `Work Items (Read & Write)`; 401/403 = `AzdoError::Auth`
  (existing auth report path, one Discord notice).

### Which build counts
- A build on the base branch queued at or after the merge time whose `sourceVersion` contains the
  merge: `git merge-base --is-ancestor <commit sha> <sourceVersion>` in `repo_path` (fixed-argv,
  `work/git.rs`; `git fetch` first when the sha is unknown). Handles batched CI runs and later
  merges by others.
- Newest such build wins. Its stage:
  - `completed` + `succeeded` -> review write (below).
  - `completed` + other result -> failure (below).
  - otherwise -> keep waiting.

### Row lifecycle (`work.rs`)
- New row status `DEPLOYING = "deploying"` (icon 🚀 in `!work status`). `run`, after merge:
  link write as today, then rows -> `deploying` (`sha` = commit sha, `note` = merge sha), thread
  message `🚀 merge เข้า <base> แล้ว — รอ CI stage "<stage>" ก่อนส่งรีวิว`.
- `link_and_review` splits into `add_links` (at merge) and `send_to_review` (state + fields
  PATCH, rev re-read, `codes_review` rows; the existing `🔍 ส่งรีวิวแล้ว` message moves here).
- `watch_deploys()` runs in `poll_at` before `watch_reviews`, **also outside work hours** (it
  only reads CI and writes cards the owner already approved). One builds list per base branch per
  poll, shared by every `deploying` row.
- Group run (`group_id`): all children of one merge share the sha, so they move together.
- Timeout: `deploy_timeout_s` since the row went `deploying` (`updated_at`) -> failure.
- Failure (stage failed/canceled/skipped or timeout): rows -> `failed` with note
  `deploy: <result> build <id>`; thread message with the build URL; cards stay `In Progress`;
  ERROR `work: deploy gate failed` `id= build= result= stage=`. The owner fixes CI and runs
  `!work deploy <WI id>` to re-check (sets the rows back to `deploying`).
- Boot `recover`: `deploying` rows are left as they are; the next poll checks them.

### Config (`[azdo]`, `config.example.toml`, `keys::*`, docs/config)
- `deploy_pipeline_id = 0` (0 = gate off: today's behaviour). Owner sets `2014`.
- `deploy_stage = "Deploy Dev to Gitops Repo information"`.
- `deploy_timeout_s = 3600.0`.
- `review_fields = "Custom.Fixedstatus=2-Ready to test;Custom.RootCauseValue=Coding Issue"`
  (`ref=value;..`, applied to bug children only; empty = state only).

### Logs
- INFO `work: deploy wait` `ids= sha= build= stage_state=` once per state change (not every poll).
- INFO `work: deploy passed` `ids= build=`; ERROR as above; WARN `work: builds read failed`
  (row stays `deploying`, next poll retries).

## Implementation plan
1. `work/azdo.rs`: `Build`, `StageState`, `builds_for`, `build_stage` + parsers (`to_builds`,
   `stage_from_timeline`), field-writing `set_review(id, state, fields)` (one PATCH).
   Tests: parser unit tests on recorded-shape JSON in `crates/bot/tests/daily_work.rs`; fake
   AzDO server (`tests/azdo_fake/mod.rs`) answers `build/builds` and `.../timeline`.
2. `work/git.rs`: `is_ancestor(repo, sha, of)`.
3. `work.rs`: config keys, `DEPLOYING`, split `link_and_review`, `watch_deploys`, `!work deploy <id>`,
   status icon. Tests: merge -> rows `deploying`, cards not in Code Review; stage succeeded ->
   one PATCH with state + 2 fields on a bug, state only on a Task; stage failed -> rows failed,
   card untouched; timeout; gate off (`deploy_pipeline_id = 0`) = old flow; build not containing
   the sha is ignored.
4. Docs: `docs/daily-work.md` (flow step, statuses, commands), `docs/config.md` keys,
   `config.example.toml`, README row unchanged.

## Verification
- `cargo test -p bot --test all daily_work`
- `cargo xtask gate --only check-config`
- Live (manual): one `!work now` run on a real bug card; the card stays `In Progress` until the
  pipeline stage is green, then shows `Code Review`, `2-Ready to test`, `Coding Issue`.

## Open points (owner)
- PAT scope: does the bot's PAT include `Build (Read)`? Without it the gate fails with
  `AzdoError::Auth`.
- Failure behaviour above (rows `failed`, card stays `In Progress`, `!work deploy <id>` to
  re-check) is the default; alternative: set the card to `Impediment` automatically.

## Addendum 2026-12-11
`add_links` (the commit `Hyperlink`) no longer exists: `land` goes straight to `arm_deploy`, and
`link_and_review` is only `send_to_review` + row bookkeeping. See
[work-parent-link](work-parent-link.md#addendum-2026-12-11-owner-mention-only-in-the-merge-message-no-bot-link-writes).
