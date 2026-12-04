# Prompt eval (`bot::prompt_eval`, `bot::prompt_eval_ui`)

Prompt eval (M7.7). A target backend runs every suite prompt in a scratch session, a judge backend scores the artifacts against a per-prompt rubric (0-100 per prompt, never summed), the progress card is edited in place and ends as the scored result.

## Where
- Core: `crates/bot/src/prompt_eval/` — `mod.rs` (`Config`, `Eval` store, `EvalState`, `Arm`, `EvalHost` trait, `apply_pick`, keys `KEY_*`), `run.rs` (`run_multi_arm`, `run_calibration`, one-run-per-owner registry `is_running` / `active_run` / `request_stop` / `release`), `judge.rs`, `suite.rs` (discovery, rubrics, run dirs, `prune_run_dirs`), `report.rs`, `embeds.rs`.
- UI: `crates/bot/src/prompt_eval_ui.rs` (`EvalUi`: `card`, `picker`, `click`, `handle_command`, `KIND = "eval"`, `dashboard_button`), `prompt_eval_ui/command.rs` (`!eval` grammar), `drive.rs` (run driver), `host.rs` (`LiveHost`, the real `EvalHost`).
- Wiring: `lifecycle/wiring.rs` builds `Eval` + `LiveHost` + `EvalUi` into `Commands::eval`; `BuildCommands` gets `&Parts` (`Jobs::parts()`) for the edit queue and cards.
- Dispatch: `!eval` / `!evaluate` are `Rule::Word` in `dispatch::COMMANDS` (args pass through); shorthands `eval` / `evaluate` (fuzzy, e.g. `!eva`) open the card. Clicks: router `KIND` arm, `router/clicks.rs::eval`.
- Shipped suite: `assets/prompt-eval-suite/` (`<stem>.md`, `rubrics/<stem>.json`, `reference/`), embedded and written once to `<data>/prompt-eval-suite` unless `SAENGHARNESS_EVAL_SUITE_DIR` is set (`suite::resolve_suite_dir`; existing files never overwritten).

## Commands (`!eval` = `!evaluate`)
- `!eval` / `!eval status`: the card (state from `Eval::get_state`, the one resolver; every select `default=` and reply reads it).
- `!eval start|run|go`: suite run. `!eval calibrate`: calibration (judge scores the `reference/` artifacts; below `SAENGHARNESS_EVAL_CALIBRATION_MIN` = rubric too strict).
- `!eval stop`: stop after the current prompt. Card button `stop_now` kills the running turn (`EvalHost::kill_job`).
- `!eval target|judge <backend>`, `!eval model|effort <value>` (judge pick).
- `!eval arm <name> [target=..] [judge=..] [model=..] [effort=..]` adds/replaces an arm; `!eval arm` lists, `!eval arm clear` empties. Arms set = multi-arm run, result is `embeds::comparison_embed`.
- `!eval promote <run-dir>`: copy a run's artifacts into the suite `reference/`.
- Card clicks (`saengharness:eval:<action>`): `start`, `stop`, `stop_now`, `calibrate`, `local_ctx`, `target`, `judge`, `target_model`, `judge_model`, `open`, `pick`, `page`.

## Flow (`EvalUi::drive`)
1. Refuse if `run::is_running(owner)` (`run::BUSY`) or `suite::suite_problem` (missing dir / no `.md`).
2. Post the start embed (`queue.out().send`); a ticker edits it every 2 s with progress.
3. `spawn_blocking` runs `run_multi_arm` / `run_calibration`. Per prompt: wipe + prepare the target session (channel `target_channel_id(owner)`), prime (`READY`), task turn, collect artifacts (capped `ARTIFACT_CAP` per file, `ARTIFACT_TOTAL_CAP` total), judge turn (channel `judge_channel_id(owner)`), parse the breakdown against the rubric, write `result.json`, `stats.json`, `report.md`, `<label>.<stdout|stderr>.log`; store the record (`eval_runs`).
4. Target timeout or error with no artifacts = forced fail, judge skipped. Judge editing the run folder = `judge_tampered`.
5. Final `flush_edit`: `summary_embed` (one arm) / `comparison_embed` / `calibration_embed` / error. Then `zero_packet`: every prompt scored nothing = P2 self-repair card (`self_repair::eval_zero_packet`, needs `cards`).

## State
- SQLite `eval_state` (per owner channel JSON: target, judge, picks, local ctx, selected prompts, arms) and `eval_runs` (`run_dir`, `prompt`, `body`, `created_at`) — `prompt_eval::SCHEMA`, in `bot::MIGRATIONS`.
- Run folders: `<data>/eval-runs/<stem>-<YYYYMMDD><seq>/`.
- Target/judge keys: `BACKENDS` or `anvil:<profile>` (`canonical_backend`; an old `harness` / `harness:<p>` reads as `anvil` / `anvil:<p>`, the Anvil backfill rewrote stored JSON). Local = `EvalHost::local_url` (`Models::local_url`): local ctx pick applies and the record snapshots `<base_url>/v1/models`.
- Defaults: target `anvil`, judge `agy` (model `opus`, effort `medium`), local ctx `128K` (was `256K` until llama-server went to `--ctx-size` 131072, 2026-11-03).

## Settings (`Config::from_settings`, read at boot; [config](config.md))
- `SAENGHARNESS_EVAL_ARTIFACT_CAP` 200000 (min 1000), `SAENGHARNESS_EVAL_ARTIFACT_TOTAL_CAP` 400000 (min 1000): chars of artifacts sent to the judge.
- `SAENGHARNESS_EVAL_CALIBRATION_MIN` 90 (0..=100).
- `SAENGHARNESS_EVAL_JUDGE_TIMEOUT_S` 900, `SAENGHARNESS_EVAL_TARGET_TIMEOUT_S` 10800 (min 60).
- `SAENGHARNESS_EVAL_SUITE_DIR` `""` = shipped suite under `<data>`.
- `STORAGE_EVAL_RUNS_KEEP_DAYS` 14 (1..=3650): `Eval::prune_runs`; scheduled by the daily idle cleanup via `prune_runs_in`, which also deletes the pruned dirs' `eval_runs` rows ([storage-cleanup](storage-cleanup.md)).
- `LiveHost::llamacpp_models(base_url)` snapshots `<base_url minus /v1>/v1/models` (5 s) of the local profile into the record; hosted = none.

## Log lines (target `bot::prompt_eval*`)
- Happy path: `eval-ui: command` / `eval-ui: run start`, `eval: suite start`, per prompt `eval: prompt start`, `eval-host: turn start` (target, then judge), `eval: prompt done`, `eval: suite done`, `eval-ui: run done`.
- Refusals (no run): `eval-ui: start refused, run active`, `eval-ui: start refused, suite unusable`.
- Forced fails (judge skipped): `eval: forced fail, target timeout, judge skipped`, `eval: forced fail, target errored with no artifacts, judge skipped`, `eval: target did not reply READY`.
- Judge trouble: `eval: judge run errored`, `eval: judge breakdown does not fit the rubric`, `eval: judge modified the run folder` (status `judge_tampered`), `eval: artifacts clipped before judging`.
- Rubric file bad: `eval: rubric <path> ...; scoring without it`.
- Stop: `eval: stop honoured mid-prompt`, `eval: hard stop kills the running turn`, `eval-host: job kill`, `eval: turn hit its ceiling, killing`.
- Faults: `eval-ui: run task died`, `eval-ui: progress card not sent; run skipped`, `eval: turn panicked`, `eval: state write failed`, `eval: run row store failed`.
- Host fallbacks: `eval-host: local ctx not pinned`, `eval-host: llama.cpp models snapshot unavailable`.
- P2: `eval-ui: zero-output self-repair card` / `eval-ui: self-repair card skipped`.
- Dropped errors (WARN): `eval: usage log read failed` (path, error; NotFound skipped), `eval: state serialise failed` (channel, error), `eval: run rows read failed` (error), `eval: suite dir entry unreadable` / `eval: runs dir entry unreadable` (dir, error), `eval: artifact stat failed`, `eval: manifest file read failed`, `eval: artifact read failed` (path, error), `eval-ui: card state lock failed` (poisoned lock), `eval-host: llama.cpp models fetch failed` (error). `eval: state write failed` also fires from `put_raw_state`.

## Tests
- `crates/bot/tests/prompt_eval.rs` (store, picks, suite, judge parse, report), `prompt_eval_run.rs` (runner, stop, forced fail, calibration), `prompt_eval_ui.rs` (card, picker, clicks, drive), `self_repair.rs::eval_zero_packet_reads_artifacts_from_stats`, `dispatch.rs::eval_and_its_alias_are_word_commands_with_args`, `commands.rs::eval_*`.
- Smoke S7.2: `cargo test -p saengharness --test all smoke_prompt_eval:: -- --ignored --nocapture` (needs filled `.dev/config.toml`; empty or `required` values fail fast).

## Deviations / gaps
- `!eval <args>` works as a word command.
- No runs-dir env override: runs always under `<data>/eval-runs`.
- `dashboard_button` (🧪) exists but the dashboard does not render it yet.
- Run-folder prune not scheduled (M8).
