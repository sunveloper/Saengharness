# Cancel the card's own build after the deploy gate passes

Owner 2026-12-09. Status: implemented. Builds on [work-deploy-decouple](work-deploy-decouple.md).

## Goal
- When the deploy gate passes a card (`work: deploy passed`), cancel the rest of that card's own
  build of pipeline `deploy_pipeline_id`. The rest is the stages after `deploy_stage`: Prf, the
  PRD approvals, Prd, the release report. The goal is to stop finished builds piling up as
  `inProgress` while they wait for approvals.
- Only the build of that card's own commit. Never a build of another commit.

## Non-Goals
- No stage-level cancel: the whole build is cancelled.
- No cancel on a failed or timed-out gate.
- No cancel of builds the bot did not start through a card merge.

## Prerequisites (owner)
- PAT scope **Build (Read & execute)**. Today it has Read only; a cancel then fails with 401 or 403.
  The failure is logged and the card still moves to Code Review.
- The team agrees that a card's own build will never be promoted to Prf/Prd. A later build that
  contains the commit carries the code on.

## Design
### Which build ("own build")
- A row in `deploying` stores `sha` (the card commit) and `note` (the merge commit on the base
  branch, written by `arm_deploy`).
- The own build is the build in the listed builds whose `sourceVersion` starts with the row's merge
  sha. A push of the merge creates exactly one build on that commit. No ancestor check is used here,
  so a build of a later commit can never match.
- When `note` is empty or no build matches, nothing is cancelled. The bot logs
  INFO `work: deploy cancel skipped reason=no own build`.

### When
- In `watch_deploys`, after `DeployVerdict::Pass { build }` and after `deploy_review` has run.
  The cancel never delays or blocks the Code Review write.
- Cancel only when all of these hold:
  1. `deploy_cancel_after_pass = true`.
  2. The passing `build` is the row's own build. When a later build passed it (its own build
     was canceled or failed), that later build belongs to another commit and stays untouched.
  3. The build `status` is not `completed` (still `inProgress` or `notStarted`).
- One green build can pass several shas in one tick (D3), but it is the own build of at most one
  of them, so it is cancelled at most once per tick. A set of build ids cancelled in this process
  prevents a second call on a later tick.

### How
- `azdo.rs`: `cancel_build(id)` sends `PATCH {org}/{project}/_apis/build/builds/{id}?api-version=<api_version>`
  with body `{"status":"cancelling"}`. It returns `Ok` on 2xx and `AzdoError` otherwise
  (an `Auth` error goes through `report_auth` as today).
- `work.rs`:
  - ok: INFO `work: deploy build cancelled build=<id> ids=[..] sha=<sha>`, and one thread line
    `🛑 build <id> cancelled after <deploy_stage> passed` via t!(th, en).
  - error: WARN `work: deploy cancel failed build=<id> error=<e> next="needs Build (Read & execute)
    on the PAT; card already in Code Review"`. No retry and no thread line.
- Effect on the gate itself: none.
  - The passed row has already left `deploying`.
  - Any other waiting sha that contains this build sees `canceled` for its later stages. A
    cached or completed `deploy_stage` record of this build stays `succeeded`, so it still passes.
  - A build canceled before its Dev stage ran is never one we cancel (rule 2 needs it green).

### Config (`[azdo]`)
- `deploy_cancel_after_pass = false`. It stays off until the owner widens the PAT and turns it on.
  It is read via `keys::AZDO_DEPLOY_CANCEL_AFTER_PASS`, with its default in `config.example.toml`.

## Implementation plan
1. `work/azdo.rs`: add `cancel_build`. The fake in `tests/azdo_fake/mod.rs` records cancel calls
   and can answer 403.
2. `work.rs`:
   - Add `Config.deploy_cancel_after_pass`.
   - Add a pure `own_build(builds, merge_sha) -> Option<&Build>` (prefix match, case-insensitive).
   - Add the cancel step after `deploy_review` in the Pass arm, plus a `deploy_cancelled: Mutex<HashSet<i64>>`.
3. `config.example.toml`, `docs/daily-work.md` deploy gate section.
4. Tests (`daily_work.rs`, names contain `deploy_cancel`):
   - switch off: no cancel call.
   - own build green while `inProgress`: one cancel, then the thread line.
   - passed by a later build (own canceled): no cancel.
   - build already `completed`: no cancel.
   - 403 on cancel: WARN, the row is still `codes_review`, no retry on the next tick.
   - `own_build` prefix match, and no match for a later commit.

## Deviations
- The skip log has two reasons: `reason=no own build` (no match, or the passing build is not the
  own build) and `reason=completed`. Neither is logged when the switch is off.
- A build id is added to `deploy_cancelled` before the call, so a failed cancel is also never
  retried in this process.
- Tests: `daily_work.rs` const `DEPLOY_STAGE` was still the old name
  `Deploy Dev to Gitops Repo information` after the config default changed to
  `Deploy Dev to Gitops Repo` (2026-12-09); every deploy tick test then failed with
  `work: deploy stage not found`. Aligned to the new default.

## Verification
- `cargo test -p bot --test all deploy`
- `cargo test -p bot --test all daily_work`
- `cargo xtask gate --only check-config`
- Live: widen the PAT, set `deploy_cancel_after_pass = true`, restart the bot and run one card. The
  card's build should show `Canceled` right after `Deploy Dev to Gitops Repo` turns green, and the
  child should be in Code Review.
