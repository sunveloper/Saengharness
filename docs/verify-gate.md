# verify-gate

- Where: `crates/bot/src/verify_gate.rs`. Post-turn verify check. Runs through `bot::bg_check::BgCheck::run_suite` ([progress](progress.md#bg_check)).
- Tests: `crates/bot/tests/verify_gate.rs` (48: detection, settings, real `cmd` runs incl. a grandchild-tree kill, green memory on a real git repo, docs-only, `check` flow on a fake `VerifyDeps`). Post-turn wiring: `crates/bot/tests/jobs.rs` (fake backend). Smoke: `tests/smoke_verify_gate.rs` (S6.4 verify part, incl. a held red via `SystemDeps::for_turn`; [smoke-checks](smoke-checks.md#m6)).
- Settings: [config](config.md#verify-gate-settings-botverify_gateverifysettingsfrom_settings).

## Flow (`check(checks, job, repo, deps, held) -> CheckResult`)
Order; first hit wins. `CheckResult{verdict: Option<bool>, notice: Option<Notice>}`.
1. `deps.repo_changed()` false: skip (`None`, no notice).
2. `deps.command(repo)` none (gate off, nothing detected): skip.
3. `matches_last_green(repo, cmd)`: `Some(true)`, no run.
4. `only_docs_changed(repo)`: skip.
5. `key_before = tree_key`; INFO `verify gate start`; `run_suite` runs the command and reads `key_after`; INFO `verify gate done`.
6. `key_before != key_after`: INFO `verify gate result dropped — tree changed mid-run`; skip.
7. ok: `remember_green`; `Some(true)`, silent.
8. inconclusive (timeout, missing binary, failed start): `Notice::Inconclusive(verify_timeout_note | verify_env_error_note)`; verdict `None`.
9. red: `Notice::Red{headline, prompt}`; headline `⚠️ เทสต์ไม่ผ่าน` + `OWNER_SUFFIX`, or `⏸️ ...` + `HELD_SUFFIX` when `held`; prompt = `verify_followup_prompt(o, 1, 1)` + `\n\n` + `touched_rules` (when non-empty); `Some(false)`.
- Blocking step panics or `JoinError`: WARN, skip (never a failure). `NOT_VERIFIED_NOTE` = the ⚪ text for a cancelled run.
- Caller posts the notice: see Post-turn wiring.

## Post-turn wiring (`crates/bot/src/post_turn.rs`, M6.13)
- Seam `RunBackend::post_check() -> Option<Arc<PostTurn>>` (`Backends::with_post_check`, built in `lifecycle/wiring.rs`); none = `PostTurn::scan_only()` (sloppy scan, verify off, own `BgCheck`).
- `jobs.rs` turn end, done turn with a repo + turn-start baseline: `post_turn::start(post, out, cards, Turn{job, channel, repo, baseline, held}, settle)`; runs as the job's `BgCheck` entry, returns at once.
- `check` order: sloppy scan (`sloppy_guard::scan`; log only, no notice since owner
  2026-11-21). Then `verify.enabled`: `SystemDeps::for_turn(settings, db, repo, start)` +
  `verify_gate::check`; `Red` = `Notice::prompt(headline, prompt)` (folded, the owner sends it;
  never an auto fix job); `Inconclusive` = plain note, split by `out::chunk_text`, never cut.
- `held` = closure read at post time: asks pending, gate opened this turn, `owner_must_answer`, or `gates.has_open(thread)`. Held picks the ⏸️ headline.
- Feedback card (owner 2026-11-21, [llm-feedback](llm-feedback.md)): the same scan pass returns
  `sloppy_guard::repo_changed_since`; after the verdict `llm_feedback::qualifies(verdict, changed)`
  posts the one-button card (a green gate, or a moved tree) — no model call and no cap; pressing
  its button starts the feedback turn (`router.rs`). WARN `post-turn: feedback card not sent`.
- `settle(verdict)` fires once: verdict; `None` on cancel (channel gets `NOT_VERIFIED_NOTE`), crash, error turn, no repo, closed thread. It writes the experience row (`verified`) + continuity (`memory_feed`, [memory-feed](memory-feed.md)).
- Cancel: a new turn in the repo cancels other channels' checks (`BgCheck::cancel_repo(repo, Some(ch))`); `!kill` cancels the thread's (`JobControl::cancel_pending`, reply lists `` `job` (background check)``).
- Log: INFO `post-turn: check cancelled, unverified`; WARN `post-turn: check crashed, unverified`, `post-turn: notice not sent`, `post-turn: note not sent`, `post-turn: feedback card not sent`, `verify gate: db not opened, unverified`.

## Seams (`trait VerifyDeps`)
- `SystemDeps{settings, conn, baseline, pre_untracked, changed, turn_start}` = real git + SQLite. `SystemDeps::for_turn(settings, db, repo, Arc<sloppy_guard::Baseline>)` fills them from the sloppy-guard turn-start baseline: `changed` = `repo_changed_since`, `pre_untracked` = its untracked source keys, `turn_start` feeds `touched_rules` (`sloppy_guard::touched_rules`; none = `""`). `timeout_s` default 600.

## Command detection (`detect_verify_command`, `verify_command_for`)
- Gate off: none. `SAENGHARNESS_VERIFY_COMMAND` set: that, for every repo.
- Order, first match: pytest (`pytest.ini`, `pyproject.toml` `[tool.pytest`, `setup.cfg` `[tool:pytest]`, or `tests/`/`test/` holding `test_*.py`): `<.venv|venv python, else python> -m pytest -q`; then `package.json` with a non-placeholder `test` script: `bun run test` / `pnpm test` / `yarn test` by lockfile, else `npm test --silent`; then `Cargo.toml`: `cargo test`; then `go.mod`: `go test ./...`.

## Run (`run_verify(repo, command, timeout)`)
- `Program::RepoTestCommand` through `cmd /C`, Job Object, `ConsoleMode::Inherit`; stdout+stderr drained by threads.
- Timeout: `kill_process_tree` (fallback `child.kill`), `timed_out=true`. Then always `job.kill()` (leftover pipe holders die even after a normal exit); drain bounded 10 s.
- `inconclusive()`: timed out, or `env_error` (failed start, or lowercased output contains a `MISSING_BINARY_MARKERS` entry: `is not recognized as an internal or external command`, `command not found`, `: not found`, `no module named pytest`).
- Output `cap`: ≤ `VERIFY_OUTPUT_CAP_CHARS` 1000; pytest output keeps decisive lines (`E `, `FAILED `, `ERROR `, summary) first, then the tail.

## Green memory (SQLite `verify_green`)
- `tree_key(repo)` = sha1(`HEAD` + `\n` + raw `git status --porcelain`); none without a commit. Git output is NOT trimmed (porcelain leading spaces matter), so a local `git()` helper is used, not `SystemGit::run`.
- `remember_green` upserts `(repo_key, tree_key, command, ts)`; `tree_matches_last_green` needs both key and command equal. Keyed by `bg_check::repo_key`.

## Docs-only (`only_docs_changed`, `is_doc`)
- Changed = diff vs baseline HEAD + untracked not in `pre_untracked`. A commit during the turn, git error: unknown, run the suite.
- Doc = under `docs/` or `scripts/` (or any `/docs/` dir), or `.md`/`.rst`, or `.txt` except `requirements*`/`constraints*`/`cmakelists*`.

## Design notes
- Default off (owner, 2026-10-20).
- `SAENGHARNESS_VERIFY_TIMEOUT_S` clamped 30..=86400.
- No `VERIFY_MAX_ROUNDS`: always round 1/1.
- Green memory in SQLite.
- After a normal exit the Job Object kills leftovers at once.
- `verify_timeout_note` takes `timeout_s`, not the global.
- Codegraph `Baseline` has no untracked set: passed separately (`pre_untracked`); from the sloppy-guard baseline it holds untracked source files only.
- The verdict settles experience/continuity after the check.
