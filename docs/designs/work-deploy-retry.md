# Retry a build that failed for an infrastructure reason

Owner 2026-12-09. Status: superseded (owner 2026-12-09): retry removed, see daily-work deploy gate.
Was: implemented 2026-12-09 (see Deviations). Builds on [work-deploy-decouple](work-deploy-decouple.md) and
[work-deploy-cancel](work-deploy-cancel.md).

## Problem
- Builds of pipeline `deploy_pipeline_id` sometimes fail without any fault in the code, for
  example build 201370 with `SonarQube Server: Error while executing task Analyze`.
- Today the deploy gate marks the rows `failed` once every containing build has ended and none is
  green. The owner then has to re-run the failed jobs in the AzDO UI, which is what the owner
  meant by "Retain". The owner has done this by hand, up to 3 times, until the build passes.

## Goals
- The bot re-runs the failed jobs of a build that failed with a known transient error. It does
  this at most `deploy_retry_max` times per build (default 3), then fails the rows as today.
- An error that is not transient (a test, compile or lint failure) still fails at once, with no retry.
- The retry state survives a bot restart.

## Non-Goals
- No LLM decides whether an error is transient: the decision is a configured pattern list.
- No new build is queued; only the failed jobs of the same build are re-run.
- No retry of builds that do not decide a `deploying` row.

## Design
### Spot a transient failure
- `build_stage` already reads `build/builds/{id}/timeline`. From that same reply, collect the
  records whose `result` is `failed`. For each, take its `name`, `attempt` and `issues[].message`
  (type `error`).
- A failure counts as transient when every failed `Task` record has at least one error message
  containing (case-insensitive) one of `[azdo] deploy_retry_patterns`.
  - Default pattern: `"SonarQube Server: Error while executing task Analyze"`.
  - "Every" matters: a SonarQube error next to a failed unit test is not transient.
- A failed build with no readable error message is not transient. It fails as today.

### Attempt count (restart-safe, no new table)
- AzDO numbers each job run in the timeline record field `attempt` (1 = first run, 2 = first
  re-run, ...). The bot uses the highest `attempt` among the failed records.
- Retry while `attempt <= deploy_retry_max`. With 3, that is up to 3 re-runs (4 runs in total),
  which matches the owner's manual limit. `deploy_retry_max = 0` turns the feature off.
- Since the count lives on AzDO, a restart or a re-armed row never retries more than the limit.

### Re-run
- Call `PATCH _apis/build/builds/{id}?retry=true&api-version=<api_version>` with an empty body `{}`.
  This is the API behind "Rerun failed jobs": the build goes back to `inProgress` and keeps its id.
- The PAT needs **Build (Read & execute)**. It already does after the cancel feature.

### Where in the gate (`watch_deploys` / `deploy_verdict`)
- `deploy_verdict` stays pure. Before it runs, every containing build that is `completed` and
  failed, and that is transient under the limit, is turned into a "retrying" entry: the bot
  re-runs it and treats it as not ended. The verdict is then `Wait`, not `Fail`.
- The completed-stage cache is keyed by the listed build status/result, so a re-run build is read
  again (W6 rule). The timeout clock already restarts from the build's new `startTime`.
- Each build is re-run at most once per tick and once per attempt number: an in-memory set of
  `(build id, attempt)` stops a double PATCH before AzDO shows the new attempt.

### Messages
- Re-run ok: INFO `work: deploy build retried build=<id> attempt=<n>/<max> reason=<pattern>`, plus
  one thread line `🔁 build <id> failed on <record>: <message cut to 200>; re-running failed jobs (<n>/<max>)` via t!.
- Re-run error (for example 403): WARN with `next=`. The rows then fail as today, with the error in the note.
- Limit reached: the rows fail as today, and the note adds `transient error, retried <max> times`.

### Config (`[azdo]`)
- `deploy_retry_max = 3` (0 = off).
- `deploy_retry_patterns = ["SonarQube Server: Error while executing task Analyze"]`. Each entry
  is a plain substring, not a regex, which keeps it simple and safe.

## Implementation plan
1. `work/azdo.rs`:
   - Have `build_stage` also return the failed records (`name`, `type`, `attempt`, error messages),
     for example a `Timeline { stage, failed }` struct.
   - Add `retry_build(id)`.
   - Have the fake in `tests/azdo_fake/mod.rs` return failed records with issues and record retry calls.
2. `work.rs`:
   - Config keys.
   - A pure `transient(failed, patterns) -> Option<String>`, which returns the matched pattern.
   - The retry step in `watch_deploys` before `deploy_verdict`, the `(id, attempt)` guard and the messages.
3. `config.example.toml` and the deploy gate section of `docs/daily-work.md`.
4. Tests (`daily_work.rs`, names contain `deploy_retry`):
   - The SonarQube failure is re-run and the row stays `deploying`.
   - The re-run build goes green and the row moves to `codes_review`.
   - At attempt 4 with max 3: no re-run, the row is `failed` with the note.
   - SonarQube plus a failed test record: no re-run.
   - No error message: no re-run.
   - 403 on the re-run: WARN, and the row is `failed`.
   - `deploy_retry_max = 0`: no re-run.
   - No second PATCH within the same attempt across two ticks.

## Verification
- `cargo test -p bot --test all deploy`
- `cargo test -p bot --test all daily_work`
- `cargo xtask gate --only check-config`
- Live: after a SonarQube failure, the thread shows `🔁` and AzDO shows attempt 2 of the failed job.

## Deviations
- The retry step runs only when no containing build read this tick is green (a green build
  passes the rows; re-running a failed one would be wasted).
- The retry note goes into the Fail `result`, so the row note reads
  `deploy: failed · transient error, retried <max> times build <id> · <blame>`; a re-run error
  adds ` · retry failed: <error cut to 200>` the same way.
- Over the limit also logs INFO `work: deploy retry limit reached` (build, attempt, max).
- `deploy_retry_patterns` is read through the shared list getter, which joins a TOML list with
  commas and splits it again: a pattern must not contain a comma.
- A retrying build goes to `deploy_verdict` with build status and stage state `retrying` (not
  `completed`), which is what makes the verdict `Wait`; the `deploy wait` log shows it.
- `deploy_retry_max` is clamped to 0..100.

## Open points
- Add more transient patterns (agent lost, timeout to a registry)? Add them to the config list when they show up.
- The REST shape (`retry=true` on Builds - Update) comes from the AzDO docs as known to the
  author. It is not yet tried on this org; the first live failure confirms it.
