# Deploy wait off the card path (`!work`, deploy gate v2)

Owner 2026-12-09. Status: implemented (2026-12-09). Builds on [work-deploy-gate](work-deploy-gate.md) and
[work-sprint-batch](work-sprint-batch.md).
Owner 2026-12-09: the Fail and timeout rules below (`deploy_timeout_s`, `deploy_queue_timeout_s`)
were replaced by wait-until-green (docs/daily-work.md step 8b): a row passes on any green
containing build, a failed build only posts one notice, else it waits until `!work deploy <id>`.

## Finding (code trace, 2026-12-09)
- The proposed "intermediate status" already exists: `run` merges, pushes, then `arm_deploy` sets
  rows `deploying` and returns (`work.rs` merge step). The card stays `In Progress` on the board.
  `run` does not wait for CI.
- The next card does not wait either: `batch_outcome` counts `deploying` as clean. The auto poll
  picks new cards while rows are `deploying`.
- "Wait only for the last commit" is mostly there too. `deploy_build` takes the newest base-branch
  build whose `sourceVersion` contains the sha (`git merge-base --is-ancestor`). A later push's
  build therefore also decides the earlier cards.
- Logs up to 2026-12-08 show only the pre-gate flow (`work: merged` at the old `work.rs:3248`).
  The 30-minute block is not from this code: either the running exe predates commit `5de3a8f`, or
  the wait is elsewhere. Confirm after deploy with the `work: deploy wait` / `work: batch card` timestamps.

## Real gaps found
1. **Watcher starves during a batch.** `watch_deploys` runs only inside `poll_at` under `poll_lock`.
   `run_approval` holds that lock per card, so a long batch skips every poll ("previous poll
   running"). No `deploying` row reaches Code Review until the batch ends.
2. **Timeout counts queue time.** The clock starts at arm time (`updated_at`). With 1 push = 1
   run of about 30 min and serialized runs, card 1 of a 4-card batch can wait more than 2 h for the
   newest build that contains it. It then fails at `deploy_timeout_s = 3600` even though nothing broke.
3. **Wrong blame.** The newest build containing sha A decides A. If B (pushed later) breaks that
   build, A is marked failed although A's own build already deployed it. If the pipeline cancels a
   superseded run (`canceled`), A also fails, though `canceled` is not a failure.
4. **Restart / gate-off** paths are fine. Rows live in the DB, and `recover` leaves `deploying` alone.

## Goals
- Code Review writes happen within one watcher interval of the stage passing, even while a batch
  or a long card runs.
- No false failures from queueing, cancel-superseded runs or a later commit's breakage.
- One CI success that contains many shas moves all of their cards in one pass. This is the owner's
  "single deployment wait", done by the app.

## Non-Goals
- No LLM involvement in deploy checks or board writes.
- No new AzDO board state: process changes are an admin task, and the row status `deploying` plus the
  🚀 thread line already mark it. Optional: a `deploying` tag (see Open points).
- No pipeline trigger, retry or cancel.

## LLM-driven vs application-driven batch transition
| | LLM (last card's session) | Application (`watch_deploys`) |
|-|-|-|
| Wait 30+ min | keeps a backend session and the clone lock busy, burns tokens/quota | a timer, no session |
| Restart | the session dies and the state is lost | DB rows, resumes at the next tick |
| Failure attribution | prose, non-deterministic | rule below, tested |
| Board writes | needs a PAT inside the LLM turn, against the prompt rule "do not write to AzDO yourself" | existing `deploy_review` PATCH |
| Cards from other runs / the auto loop | invisible to that session | every `deploying` row, whatever started it |
Decision: application-driven.

## Design
### D1 Own watcher task (gap 1)
- `run_loop` spawns `deploy_loop`. Every `deploy_poll_seconds` (new key, default 60) it calls
  `watch_deploys` under its own `deploy_lock` (a `tokio::Mutex<()>`), not `poll_lock`. It runs at
  any hour.
- `poll_at` no longer calls `watch_deploys`, in or outside work hours.
- `!work deploy <id>` re-arm stays as it is. The next tick picks the row up.
- Concurrency: `watch_deploys` touches only `deploying` rows, and the card path writes rows only in
  `implementing`, so no row is shared. `git fetch` / `merge-base` are read-only on the clone. One
  hazard: a fetch while a card runs `git merge`. Use `git fetch` into the remote refs only (already
  the case: `fetch_origin`) and never touch the work tree.

### D2 Judge rule per sha (gaps 2 and 3)
- `containing` = builds of the pipeline on the base branch whose `sourceVersion` contains sha,
  newest first. `own` = the oldest of them, usually the sha's own run.
- **Pass:** any completed build in `containing` has the stage `succeeded`. That code is deployed,
  so a later failure does not undo it.
- **Wait:** some build in `containing` is not completed (queued/inProgress), or `containing` is
  empty and the sha is younger than `deploy_queue_timeout_s`.
- **Fail:** every build in `containing` is completed, none succeeded, and at least one ended
  `failed`. `canceled`/`skipped` alone mean wait, since a newer build will contain the sha.
  - Blame: the note names the sha of the build's `sourceVersion` that failed first. When `own`
    failed, the card itself is the suspect. When only later builds failed, the note says
    `broken after WI #<id> (sha <later>)`.
- **Timeout** clock starts at the `startTime` of the newest build in `containing` (running time,
  not queue time). The row fails after `deploy_timeout_s` of running time. Separately, the row
  fails when no containing build appears within `deploy_queue_timeout_s` (new key, default 7200)
  of arm time.
- `builds_for` keeps `$top=20`. With `minTime` = oldest arm time minus 1 day, that covers about 20
  pushes, enough for a sprint batch. Raise `$top` to 50 if the log shows a truncated list.

### D3 One pass for many cards
- `watch_deploys` already groups rows by sha. A single succeeded build marks every older sha it
  contains as passed in the same tick (D2 pass rule).
- "Succeeded build" is not only the newest build. Per sha, the app looks at every build that
  contains that sha and passes the sha on the first green one. With one push per card, the newest
  green build contains every earlier sha, so in the normal case one green build moves the whole
  batch at once.
- Example: pushes A, B, C give builds b1 (A), b2 (A+B), b3 (A+B+C).
  - b3 green: A, B and C all pass in one tick. b1 and b2 do not matter.
  - b3 still running, b2 green: A and B pass now. C waits for b3.
  - b3 red, b2 green: A and B pass. C fails, blamed on C (its own build is the one that failed).
  - b2 red (B broke it), b3 green (C fixed it): A, B and C all pass. That code is on Dev.
- Rejected alternative: judge only the newest build. One red newest build would fail every
  waiting card, including cards already deployed green by an earlier build. Cards would also wait
  for the last run even when their own run went green earlier. One thread message per card's thread, plus
  one main-channel line `🚀 build <id>: WI #a, #b, #c → Code Review` when more than one card moves.

## State flow (rows; board state in brackets)
```
implementing [In Progress]
  -> deploying [In Progress]        merge+push done; next card may start at once
       -> codes_review [Code Review + review_fields on bugs]   D2 pass
       -> failed [In Progress]      D2 fail / timeout; thread + build URL
            -> deploying            `!work deploy <id>` (owner fixed CI)
codes_review -> done | impediment loop (unchanged)
```

## Implementation plan
1. `work/azdo.rs`: `Build` gains `start_time` (`startTime`). `StageState` stays as is.
2. `work.rs`:
   - Add a pure `deploy_verdict(sha, containing: &[(Build, Option<StageState>)], armed_at, now, cfg)`
     returning `Pass(build) | Wait | Fail{build, reason, culprit_sha}`.
   - `watch_deploys` collects stage states for every containing build (cap 5 per sha, newest first)
     and calls `deploy_verdict`.
   - Add `deploy_loop` + `deploy_lock`. Remove the calls from `poll_at`.
   - Add config keys `deploy_poll_seconds`, `deploy_queue_timeout_s` (`config.example.toml`, `keys::`).
3. Tests (`daily_work.rs`, names contain `deploy_v2`):
   - verdict table: own succeeded and a later one failed = pass; own canceled and a later one
     succeeded = pass; all failed = fail with blame; queued = wait; running past the timeout = fail;
     no build after the queue timeout = fail.
   - the watcher ticks while `poll_lock` is held (fake host blocks a card).
   - 3 shas, one success build containing all = 3 rows `codes_review` in one tick.
4. Docs: `docs/daily-work.md` deploy gate section; this doc Status set to implemented.

## Verification
- `cargo test -p bot --test all deploy`
- `cargo test -p bot --test all daily_work`
- `cargo xtask gate --only check-config`
- Live: a batch of 2 or more cards. Card 2 starts right after card 1's push, and both reach Code
  Review on the first green build that contains card 2's sha.

## Deviations (implementation, 2026-12-09)
- `deploy_verdict(containing, armed_at, now, timeout, queue_timeout) -> DeployVerdict` takes the
  two durations instead of `cfg`, and no `sha` (unused). `Fail` carries `culprit: Culprit`
  (`None` timeout / `Own` / `Later(sourceVersion)`); `Work::blame` maps `Later` to the WI text.
- A build with no stage record counts as failed only when the build itself ended `failed`
  (it died before the stage); otherwise it waits.
- Queue timeout also fires when containing builds exist but the newest has no `startTime` (still
  queued) `deploy_queue_timeout_s` after arm.
- A timeline read error counts that build as running (wait), never as pass or fail.
- Per sha the timeline reads stop at the first green build (pass is decided); each build's
  timeline is read once per tick across shas.
- `deploy_poll_seconds` minimum 10.
- `!work deploy <id>` re-arm now runs `deploy_tick` (under `deploy_lock`) instead of
  `watch_deploys` under `poll_lock`.
- v1 note `deploy: failed build <id>` gains the blame suffix ` · this card` /
  ` · broken after WI #<id> (sha <9 chars>)`; no containing build ends as
  `deploy: queue timeout build none` (v1: `timeout`).

## Fix 2026-12-09 (rows stuck `deploying` with a green stage)
- Symptom: WI rows on pipeline 2014 stayed `deploying`; every `work: deploy wait` line showed
  `<build>/inProgress/-` (no stage record), zero `deploy passed`, although the step
  `Deploy Dev to Gitops Repo information` was green.
- Cause 1: `azdo::stage_from_timeline` matched only `Stage` then `Job` records; the CD step is a
  `Task` record. Fix: types in order Stage, Phase, Job, Task, first type with a match wins. No match:
  WARN `work: deploy stage not found build= stage= records=<type:name,..>` once per build
  (`azdo::timeline_names`, ~600 chars).
- Cause 2: `deploy_builds` kept only the 5 newest containing builds, so in a 7-card batch the
  card's own (oldest) build dropped out. Fix: every containing build is kept; stages are read oldest
  first (green own build passes at once); `DEPLOY_STAGE_READS` caps only uncached reads per sha per
  tick; builds not read count as running (`unread`). `deploy_verdict` still gets every containing
  build newest first. Cross-tick cache `Work::deploy_stages` holds builds whose stage or run
  completed, keyed by the listed `status/result` (a re-run keeps the id but flips the status and
  is read again); entries leave with the build from the builds list.
- `builds_for` `$top` 20 -> 50 so a long batch keeps its own build in the list.
- Lesson: match a configured stage name against every timeline record type, and never let a
  read cap drop the build that decides the card.
- Tests `daily_work::deploy_fix_*`.

## Known limits (drift review, 2026-12-09)
- More than 50 builds in the look-back window: the own build may fall off the list (blame then
  names a later build). The read cap can delay a pass by a tick when the own build is cached-red
  and the green one is the 6th uncached.
- When every containing build was canceled and the newest started longer ago than
  `deploy_timeout_s`, the row fails as `timeout` instead of waiting for a newer build.
  `!work deploy <id>` re-arms it.

## Open points (owner)
- Also add a board tag `deploying` while waiting, so the board shows it? Default: no.
- Does the pipeline cancel superseded runs or queue them? Both are handled. Queueing makes the last
  card's wait the longest.
