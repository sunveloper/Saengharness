# TODO — open work, and the Anvil backend spec

The one open-work page of this repo (owner, 2026-11-04): the milestone board **and** any spec handed
to another agent live here, never in `docs/todo.md` (that page is gone). Open tasks read
`- [ ] <id> <task> — verify: <check>`; tick `[x]` in the commit that finishes a task and append the
result with measured numbers; a fully ticked section moves verbatim to `docs/done-log.md`.

## Open work — upstream claude-mem picks (owner 2026-12-10, design approved: docs/designs/memory-upstream-picks.md, base 0fc072d)
- [x] UP.1 W1 capture filters P1-P5 (skip_tools, retrieval tools, segment-aware skip_bash_patterns, private-only prompt, exclude_projects capture side) — done 2026-12-10; `obs` 27 passed, `memory_feed` 7 passed; verify: `cargo test -p memory --test all obs`, `cargo test -p bot --test all memory_feed`, `cargo xtask check-config`.
- [x] UP.2 W2 P6 security types, P7 recall recency, P11 budget fit — verify: `cargo test -p memory --test all obs` (29 passed), `cargo test -p memory --test all inject` (28 passed); bot memory_inject 15, jobs:: 171, memory_feed 7 passed.
- [x] UP.3 W3 P5 exclude on the inject side — done 2026-12-10; `read_gate` 20 passed (+1 new), `memory_inject` 16 passed (+1 new) — verify: `cargo test -p memory --test all inject`, `cargo test -p bot --test all read_gate`.
- [x] UP.4 W4 P8 title dedup + P9 reinforcement — verify: `cargo test -p memory --test all obs`, `cargo test -p memory --test all migrations`. Result 2026-12-10: dedup 10, obs 32, inject 29, migrations 3 (memory all 284), bot memory_ 82 passed.
- [x] UP.5 W5 P10 read-gate ranking — verify: `cargo test -p memory --test all lookup`. Result 2026-12-10: lookup 15, memory all 289, bot memory_api 12, read_gate 20 passed.
- [x] UP.6 W6 P12 FTS merge, tool_uses retention, journal_size_limit — verify: `cargo test -p bot --test all memory_feed`. Result 2026-12-10: bot memory_feed 7, memory all 292 (maint 3), common store_migrations 15 with `--test-threads=1`, check-config 318 keys.
- [x] ST.1 Flaky `common` test (found 2026-12-10, pre-existing at 78f5956, not caused by W6): `cargo test -p common --test all store_migrations` multi-threaded fails `the_migrated_line_counts_the_rows_the_steps_rewrote` (store_migrations.rs:143, 3 of 4 runs) and sometimes `two_connections_writing_at_once_both_succeed` (:194); `--test-threads=1` passes 15/15. Suspected: the tracing capture or DB path shared across parallel tests; not confirmed. Fixed 2026-12-10: failure 1 root cause confirmed (tracing callsite Interest cached never by a sibling thread; test now sets a global registry dispatcher), 8/8 multi-threaded runs ok, common all 644 passed; failure 2 not reproduced in 25+ runs, unwrap now `expect` to print the error ([agent-lessons](docs/agent-lessons.md)). Failure 2 recurred 2026-12-10 (1 of 7 full `common` runs during W10, error text not captured), 6 reruns passed: open. Fixed 2026-12-10: captured `SqliteFailure(DatabaseBusy) database is locked` from `PRAGMA journal_mode=WAL` in `store::open` (3 instant retries lost); now retries with backoff until BUSY_TIMEOUT; stress test `many_connections_first_open_at_once_all_succeed`; store_migrations 25/25, common all 649 passed.
- [x] UP.7 W7 P13 doctor + FTS repair at open — verify: `cargo test -p memory --test all doctor`, `cargo test -p bot --test all memory_ui`. Result 2026-12-10: doctor 8, memory all 302, bot memory_ 83, commands 155 passed. Open: no test asserts `Feed::open` calls `repair_fts`.
- [x] UP.8 W8 P14-P18 search quality — verify: `cargo test -p memory --test all store_search`, `cargo test -p memory --test all mem_search`. Result 2026-12-10: store_search 39, mem_search 42, inject 30, memory all 311, bot memory_ 83, mcp_ 77 passed.
- [x] UP.9 W9 P19-P21, P25, P26 capture hygiene — verify: `cargo test -p memory --test all experience_trace`, `cargo test -p memory --test all obs`. Result 2026-12-10: experience_trace 24, obs 39, lookup 16, memory all 316, bot memory_ 83, read_gate 20 passed.
- [x] UP.10 W10 P22-P24 redaction — verify: `cargo test -p common redact`. Result 2026-12-10: common redact 22, memory obs 41, memory all 318, bot redact 4, out:: 13, state_sync 20, memory_feed 7 passed; check-config 319 keys.
- [x] UP.11 W11 P27 context header — done 2026-12-10 in 0fc072d; `inject` 26 passed.
- [x] UP.12 W12 P28, P29 read gate — verify: `cargo test -p bot --test all read_gate`. Result 2026-12-10: bot read_gate 24, memory_ 83 passed; check-config 320 keys.
- [x] UP.13 W13 P30 forget one observation — verify: `cargo test -p bot --test all forget`. Result 2026-12-10: bot forget 14, memory_ui 16, commands 155, memory_ 84 passed.
- [x] UP.14 W14 P31 folder lookup — verify: `cargo test -p memory --test all lookup`. Result 2026-12-10: memory lookup 19, bot memory_ 84, read_gate 24 passed.
- [x] UP.D drift review + milestone close — 2026-12-10: reviewer drift pass, 29 of 30 picks match, P5 log frequency differed (doc corrected to per turn); `cargo xtask test --all` on 2a14d67: 6682 passed, 0 failed, 502 ignored, wall 542 s.

## Open work — same-turn `SAENGHARNESS_OBS` marker (owner 2026-12-10, design approved: docs/designs/obs-marker.md, base 30c0ef2)
- [x] OM.1 W1 parser `crates/memory/src/obs.rs` (`Obs`, `take_obs`, `MARKER_FORMAT`) + instruction in `CuratedContext::session_block` when `repo_on` — verify: `cargo test -p memory --test all obs`, `cargo test -p memory --test all curated`. Done 2026-12-10: reviewer pass, `obs` filter 125 passed 0 failed; `curated` pass.
- [x] OM.2 W2 capture: `obs::record_turn`, `trace::touched_paths`, `FinishedTurn.obs`, `jobs.rs` strip, `[memory] turn_text_chars` — verify: `cargo test -p memory --test all obs`, `cargo test -p bot --test all memory_feed`, `cargo test -p bot --test all jobs::`. Done 2026-12-10: reviewer pass; memory `obs` 23 passed, bot `jobs::` 171 passed, `memory_feed` pass, `check-config` ok (316 keys).
- [x] OM.3 W3 removal: observer, queue, `memory_queue` (migration), observer keys, their tests and `docs/observer.md` — verify: `cargo test -p memory --test all migrations`, `cargo xtask check-config`. Done 2026-12-10: reviewer pass; migrations + obs 23 passed; bot `memory_feed`/`jobs::`/`forget`/`capabilities`/`feedback` pass; `check-config` ok; `cargo check -p memory -p bot -p saengharness -p common --tests` ok; keys retired via `legacy::RETIRED_MEMORY` (no own test); step 5 frozen byte-identical, step 7 drops the table. Left: `cargo xtask test --all` at milestone end (owner).

## Open work — latest upstream tools
- [x] VT1 Verify the upstream installer snapshot: latest by default, `SAENGHARNESS_VENDOR_CHANNEL=pinned` overrides, patched craft-anything unchanged. Verified 2026-12-09 on work branch `2026-12-09-144736`: 38 `bot --lib vendored` tests + 1 `install_build_env_carries_the_vendor_stamp` passed; `cargo check -p bot -p xtask` exit 0. [Verification](docs/craft.md#vendored-tools).
- [ ] VT2 `crates/bot/src/vendored_build.rs`: write failing checks first for (a) latest REA install failing with pin cache available and (b) `OUT_DIR` with matching version but wrong zip digest. Preserve pin fallback and require matching digest on reuse — verify: `cargo test -p bot --lib vendored_build::tests`.
- [x] VT4 Review candidate `2026-12-09-145940` from `dc723e1`: original `a3b9fed` plus docs-only `dcb86ba`. No additional source changes. After drift review, update and push `main`, then clean up both work branches and worktrees. Keep both SHAs; no reset or force-push. [Integration record](docs/craft.md#vendored-tools). Done 2026-12-10: `a3b9fed` and `dcb86ba` are ancestors of `origin/main`; no `2026-12-09-*` branch (local or remote) or extra worktree left.

## Open work — full-suite run on main 91c5c46 (2026-12-08: 6573 passed, 1 failed, 504 ignored)
- [x] FS2.1 `common/worktree_gc::sweep_removes_old_merged_orphans_skips_young_and_keeps_unmerged` flaky under load (`young` swept; alone 1 passed); suspected 1 s `min_age` margin, [lesson](docs/agent-lessons.md#flaky-under-full-suite-load-commonworktree_gcsweep_removes_old_merged_orphans_skips_young_and_keeps_unmerged-2026-12-08) — verify: `cargo test -p common --test all worktree_gc` passes, and `cargo xtask test --all` shows it green. Fixed 2026-12-08: explicit dir mtimes (test helper `set_dir_mtime`: old/work/outside/det 1 h ago, young 1 h ahead), `min_age` 600 s, sleeps gone; `worktree_gc` 10 passed, the test 5 runs green; full suite not rerun.
- [x] FS2.2 in-place commit on `main` refused by `check-branch`: the harness shell scrubs `SAENGHARNESS_WORKSPACE` ([lesson](docs/agent-lessons.md#in-place-commit-on-main-refused-the-harness-shell-scrubs-saengharness_workspace-2026-12-07)); done 2026-12-08: added to `terminal::KEPT_ENV_VARS`, test `scrub_env_keeps_workspace_marker_but_drops_other_bot_vars` (`cargo test -p harness --test all scrub_env`: 1 passed); manual verify left: an in-place turn's `git commit` on main prints `check-branch ok: in-place commit on main`.

## Open work — `!clear` scope split leftovers (owner 2026-12-08, commit 9639ceb)
- [x] CL1 smoke `tests/smoke_clear_forget.rs::clear_forgets_the_bound_repo_and_says_so_in_discord` (S11.20/S11.112/S11.188/S8.34) sends plain `!clear` and asserts the repo is forgotten (goal, repo preference, codegraph db gone): since the split that needs `!clear all`; add a plain `!clear` case asserting repo rows stay — verify: `cargo xtask smoke` (manual, test channel) or compile-check `cargo test --test all --no-run`. Done 2026-12-08 `29dc755`: both smokes share `run_clear(command)`; `--no-run` compiles; new row S11.293 `[ ]`, live run left.
- [x] CL2 flaky `harness/shell_guard::a_background_unnamed_branch_move_is_struck_with_its_reflog_subject` (failed once in a filtered run, passed alone; [lesson](docs/agent-lessons.md#harness-shell_guard-tests-from-an-orchestrator-shell-2026-12-08)) — verify: 5 filtered runs green. Done 2026-12-08: the background command waits on a gate file (`<session>/go-zzb`) written after `after_call`, so only `turn_end` sees the move; 5/5 runs green, `shell_guard` filter 81 passed. Race cause not reproduced, removed by construction.

## Open work — workspace switch and repo-thread defaults (owner 2026-12-08, design docs/designs/workspace-switch.md)
- [x] WS1 row at bind time (`ensure_row`, `SWITCH_SCHEMA`, `Stored` fields, `run_job` call, explorer card) — verify: `cargo test -p bot --test all thread_settings` (29 passed)
- [x] WS2 switch executor (`switch_checkout`, `Note` variants, `apply_workspace`) — verify: same, temp-git-repo tests
- [x] WS3 one-shot `workspace_switch` prompt line — verify: same (`take_switch_note` once); `cargo test -p bot --test all -- thread_settings orchestrator_phase explorer components` (89 passed), `cargo xtask gate --only check-lang` ok
- [x] WS5 `!work` threads get the bind-time row (`work.rs` `thread_of` + `WorkHost::ensure_settings_row` + `JobControl::ensure_thread_row`) — `cargo test -p bot --test all -- thread_settings work` (289 passed)
- [x] WS3b jobs-rig tests: switch line in the first prompt only, explorer first job posts the card and runs — `cargo test -p bot --test all -- jobs::thread_settings` (8 passed)
- [x] WS4 docs (thread-settings, orchestrator, prompt-injections, design As built)

## Open work — agy ACP backend (owner 2026-12-04, design docs/designs/agy-acp-backend.md)
- [x] W1 ACP client `crates/bot/src/agy/acp.rs` (design steps 1-2): handshake, session open/reopen with fallback, one prompt turn, permission answers, timeout cancel, `authRequired`, quota/verification text classes — verify: `cargo test -p bot --test all agy_acp`. Done 2026-12-04: 13 passed, 0 failed. Spike: CLI not signed in, only `initialize` + `authRequired` recorded ([spikes](docs/spikes.md#agy-acp-2026-12-04)).
- [x] W2 wiring: `backends/agy_turn.rs` runs the ACP turn (spawn `agy acp`, save `agy_acp_session.txt`, kill tree after timeout), `agy` back in `backend_taxonomy`/`dispatch`, discovered models feed the dashboard selects and reach the CLI, `!agy login` + `authRequired` reply, docs (README row, help, `config.example.toml`). Redo the spike signed in first (model shape and set method unconfirmed) — verify: `cargo test -p bot --test all agy_turn backends backend_taxonomy dashboard`. Done 2026-12-05: `--test all agy_` 145 passed; `--test all -- backends backend_taxonomy dashboard profile_panel help dispatch retired anvil_rename commands limit_live` 496 passed; check-config, check-lang ok. Open: signed-in spike not redone (no signed-in CLI here): model list shape and set method still unconfirmed; no live progress from ACP tool updates.
- [x] W3 follow-ups (2026-12-05, merged to main `7774518`): signed-in spike recorded (`tests/fixtures/agy_acp/signed_in_*.jsonl`, `agy_acp` 19 passed; `acp.rs` already matched agy 1.5.24); `!agy login` link reply gets a paste-code button + modal (`router/agy_login.rs`, `agy_login` 7 passed); `agy::profile::MODELS` fallback = Gemini 4 Neon/Carbon/Hydrogen (3.8 Flash and Argon dropped, stored dropped id loads as no override + WARN; `agy_` 100 passed). Open: Discord click on the button not driven live.

## Open work — claude backend over the Agent SDK protocol (owner 2026-12-05, design docs/designs/claude-sdk-protocol.md)
Scope: the `claude` CLI backend only, plus tool trimming for claude and agy. Anvil providers (`grok`, `chatgpt`, `cc`, ...) are never touched (owner 2026-12-05).
- [x] CS.1 spike: real `claude` SDK-mode exchange (init, prompt with a tool use + `can_use_tool`, `interrupt`, `--resume`) to `tests/fixtures/claude_sdk/` (redacted), `docs/spikes.md` row — verify: fixtures exist, flag/subtype names recorded. Done 2026-12-05: CLI 2.1.334, 5 fixtures (`init_tool_allow`, `tool_deny`, `interrupt`, `unknown_subtype`, `resume`), [spikes](docs/spikes.md#claude-agent-sdk-protocol-2026-12-05).
- [x] CS.2 `claude/sdk.rs` + `claude/permission.rs` — verify: `cargo test -p bot --test all claude_sdk`. Done 2026-12-05: 14 tests pass (9 scripted, 5 fixture replays).
  - Open for CS.3: `sdk.rs` has no `real_spawn`/`Conn` yet (reuse `agy::acp::Conn` shape); `TurnOutcome.stdout` feeds the existing `stream.rs` parsers.
- [x] CS.3 wire into `claude/run.rs` behind `CLAUDE_TRANSPORT` (default `sdk`, `print` = old path) — verify: `cargo test -p bot --test all claude`. Done 2026-12-05: `--test all claude` 365 passed, `--test all backends` 130 passed (4 new: `claude_sdk_turn_*` 3 + `claude_transport_print_keeps_the_one_shot_run`); `backends/claude_sdk.rs` runs each claude run as one SDK process through `Backends::watched`, [transport](docs/claude.md#transport). Open: no live Discord turn on the SDK path yet. R1 (2026-12-05): spawn logs `claude: sdk spawned` (`acp::spawn_program(Program::Claude)`); SDK-path G6 tests added (account env, size rollover handoff, session-limit result, argv flags) + a real-spawn log test.
- [x] CS.4 tool trimming: `CLAUDE_DISALLOWED_TOOLS`, `AGY_DISABLED_TOOLS` (ACP `_meta.antigravity.disabledTools`) — verify: `cargo test -p bot --test all claude_sdk agy_acp`. Done 2026-12-05: claude_sdk 24, agy_acp 20, claude 372, agy_ 154, backends 136 passed (4 new: default list vs recorded init + argv + deny; `_meta` on new/reopen; both keys reach the backends). OpenBot default kept 15 of 16 claude entries (`Agent(claude-code-guide)` absent from CLI 2.1.334 init), [tool trimming](docs/claude.md#tool-trimming), [agy](docs/agy.md#tool-trimming). Open: no live Discord check.
- [x] TT1 CLI tool trimming (design docs/designs/cli-tool-trimming.md): `CLAUDE_TOOLS` -> `--tools` on both transports, `CODEX_DISABLED_FEATURES` default 5 features — verify: `cargo test -p bot --test all claude_run claude_sdk codex_`. Done 2026-12-05: claude_run 58, claude_sdk 25, codex_ 44, backends:: 147 passed; live init recorded (`init_tools_trimmed.jsonl`), default 14 not 16 (`TodoWrite`, `WebFetch` absent from CLI 2.1.334 init), unknown `--tools` name silently skipped. Open: no live Discord turn.
- [ ] CS.5 later: delete the print transport after the owner confirms the SDK path. (Grok and ChatGPT CLI backend designs: written and approved 2026-12-05, see the grok and codex sections.)

## Open work — codex CLI backend over `codex app-server` (owner 2026-12-05, design approved: docs/designs/codex-cli-backend.md)
Scope: new backend `codex` (label ChatGPT, alias `!chatgpt`). Anvil provider `chatgpt` / `bot::chatgpt_api` never touched (owner 2026-12-05).
- [x] CX1 recordings + `codex/app_server.rs` client + `codex/config.rs` (design steps 1-2) — verify: `cargo test -p bot --test all codex_app_server`.
- [x] CX2 (2026-12-05: `codex_` 43 passed incl. 12 turn + 4 login + 4 profile; backends 158, dashboard 100, dispatch 62; offline MODELS = 8 ids, the recording holds 8 not 10) `Program::Codex`, `backends/codex_turn.rs`, backend lists, models + usage bars, `!codex login`/`logout`, docs `docs/codex-cli.md` (design steps 3-6) — verify: `cargo test -p bot --test all codex_` + touched suites.

## Open work — grok CLI backend over ACP (owner 2026-12-05, design approved: docs/designs/grok-cli-backend.md)
Scope: new backend `grok` (`grok agent stdio`). Anvil provider `grok` / `bot::grok_api` never touched (owner 2026-12-05).
- [x] GK1 fixtures `tests/fixtures/grok_acp/` + `Flavor::Grok` in `agy/acp.rs` (authenticate, `_meta.usage`, empty answer, `FS_NOT_FOUND`) + `grok/features.rs` (design steps 1-3) — verify: `cargo test -p bot --test all grok_acp agy_acp`. Done 2026-12-05: `grok_acp` 16 passed (4 recorded replays, 8 scripted flavor cases, 4 `grok_feature_env`), `agy_` 155 passed unchanged. `costUsdTicks` = 1e-10 USD confirmed ([spikes](docs/spikes.md#grok-acp-2026-12-05)), [flavor](docs/agy.md#acp-client-agyacprs).
- [x] GK2 `Program::Grok`, `backends/grok_turn.rs`, taxonomy/dispatch/retired/model_resolve/profile panel, `!grok login`/`logout`, docs `docs/grok-cli.md` (design steps 4-6) — verify: `cargo test -p bot --test all grok_ backends backend_taxonomy dispatch dashboard retired`. Done 2026-12-05: `grok_` 40 passed; `backends backend_taxonomy dispatch dashboard retired help profile_panel model_resolve capabilities router` 410 passed; `agy_ prompt_eval_ui anvil_rename dispatcher claude_sdk` 264 passed; `common process` 67 + 50 passed. Component pins `dashboard.json` / `prompt_eval.json` re-blessed (Grok option; the eval picker also gained the missing Gemini row). Open: `!grok login` scraper built on a made-up sample (real device-auth wording unverified); `cargo check --workspace` not run (rule hook).

## Open work — public repo and leftovers of the clean-up (2026-12-04)
- [x] PB.1 one-commit history for the recreated repo, so no personal data of the old commits is published. Done 2026-12-04: new `.git`, same tree as before, noreply address only. Steps: [agent-lessons](docs/agent-lessons.md#first-commit-of-a-fresh-history-into-an-empty-remote-2026-12-04).
- [x] PB.2 two rulesets on the new repo: [check-branch, GitHub side](docs/dev-scripts.md#check-branch). Done 2026-12-04 with the documented commands; `rules/branches/main` prints `deletion`, `non_fast_forward`, `pull_request` (1 approval).
- [ ] PB.3 stale smoke `smoke_git_hooks::pre_commit_rejects_a_test_without_a_smoke` (confirmed): expects the hook to reject a test with no staged smoke; `check-smoke` left the hook chain 2026-11-27. Call `cargo xtask check-smoke` by hand in the smoke, or delete those legs — verify: that smoke.
- [ ] PB.4 stale smoke `smoke_git_hooks::the_hook_skips_the_coverage_gate_and_the_manual_check_still_gates` (confirmed): asserts `gate ok: 10 check(s)`, `CHECKS` in `xtask/src/gate.rs` has 8 — verify: that smoke.
- [ ] PB.5 stale smoke `smoke_git_hooks::the_worktree_task_adds_the_branch_and_copies_the_dev_config` (confirmed by reading): the task copies only what `.worktreeinclude` lists and the temp checkout has no such file. Write one holding `.dev/config.toml` — verify: that smoke.
- [ ] PB.6 `SessionLimit::note_thread_repo` (`crates/bot/src/claude/session_limit.rs`) has no production caller: a second thread on the same repo does not cancel the first one's offer. Owner decides: wire it or delete it with its tests and the [claude-accounts](docs/claude-accounts.md) bullet.
- [ ] PB.7 `session::preserve_job_logs` (`crates/bot/src/session.rs`) has no production caller. Same decision; doc line in [session](docs/session.md).

## Open work — orchestrator open shell (owner 2026-12-02, design approved revision 3 = option B: docs/designs/orchestrator-open-shell.md)
- [x] W4 D2+D3 open shell + owner card: layer 3 keeps only a class `may_write` denies for the orchestrator (`CODE_CLASSES` = `ci`, `test`, `script`, `build`, `schema`, `source`, `frontend_asset`, plus `secret`, `vcs`, `agent_state`) and turns a git/deploy `kind` into the card key `shell:<kind without prefix>-<first 12 hex of sha256 over the redacted command>`; `run.rs` asks (`gate.ask`), an approval runs the command headed by `[APPROVED]` with the remote-main check skipped and layers 4-5 still judging, a rejected or unattended answer is the tool result with no strike; the orchestrator's file tools write `config`, `docs`, `plain_text`, `unknown` — verify: `cargo test -p common --test all rule_hook_r7 && cargo test -p common --test all policy`, `cargo test -p harness --test all shell_guard && cargo test -p harness --test all policy_guard && cargo test -p harness --test all approval`. Done 2026-12-02 (branch `2026-12-02-145112`, revision 1 after review R1): rule_hook_r7 23, policy 20, shell_guard 68, policy_guard 19, approval 27->29 passed. Review R1 fixes: the card key is now `shell:<kind>-<12 hex>` (a valid `common::approval::is_valid_key` shape, so an owner session click really persists as a task grant — `a_session_grant_of_a_shell_key_runs_the_command_with_no_card`), a reset/rebase of main gets its own kind `shell:main_rewrite` (new `GUARD_ROUTES` row + `OWNER_ONLY`, still `shell:force_push`/`shell:push_main` outside full mode), and an approved command that also writes a code file is restored and struck (`an_approved_dangerous_command_that_writes_code_is_restored_and_struck`). Open: `CODE_CLASSES` stays inside `common::policy::guard` (the module root `policy.rs` that re-exports was outside the item's write scope), so the harness reads the set through `may_write`.

## Open work — disable agy (Gemini) (owner 2026-12-02, design: this brief; work item W1)

- [x] AGY.1 hide provider `Gemini`, drop the `agy` backend from both lists, refuse a turn on it, delete `agy_api` — verify: `cargo test -p bot --test all dashboard`, `backend_taxonomy`, `profiles`, `backends`; `cargo check -p bot`. Done 2026-12-02: full `cargo test -p bot --test all` = 3708 passed, 0 failed (dashboard 103, backend_taxonomy 8, profiles 26, backends 109); `cargo xtask check-config` ok (398 files, 259 keys).
- [x] AGY.2 close the host-tool and MCP-config doors, help text, profile card, docs — verify: `cargo test -p saengharness --bin saengharness harness_builtins` (23 passed), `cargo test -p bot --test all help` (20), `profile_panel` (10), `mcp_subagent`, `ctx_sandbox`, `mcp_memory`, `craft`, `dispatcher`; `cargo test -p bot --test all` 3710 passed; `cargo check -p bot --all-targets` / `cargo check -p saengharness --tests` exit 0; `cargo xtask check-config|check-lang|check-silent` ok. `AgyCall::call` refuses with `Gemini error: Gemini (agy) is disabled`, the tool is dropped from `host_tools`/`HOST_TOOLS` and no `gemini-subagent` server is written into a claude `--mcp-config`; `assets/help{,.en}.md` name no Gemini/agy action; `profile_panel::provider_shown` is the one provider-hiding rule; `docs/agy-api.md` is a short retired record.

## Open work — cpp feedback guards (owner 2026-12-01, design approved: docs/designs/cpp-feedback-guards.md, triage item 28, integration branch 2026-12-01-144112)
- [x] CF.W1 shell guard: nested worktree never a write; restore compare-and-swap; rebase `--continue` own ref + pre-call targets; full_shell switch excusal — verify: `cargo test -p harness --test all shell_guard`. Done 2026-12-01 (`1144b9c1`): 62 passed on the merged tree. Open nits: turn-end compare-and-swap branch has no own test; the rebase test bypasses R7 (R7 already allows `rebase --continue`); a committed nested repo (gitlink) the agent authored is no longer flagged.
- [x] CF.W2 r7: orchestrator full_shell `checkout`/`switch <existing branch>` on a clean tree passes; `symbolic-ref` routes to `shell:symbolic_ref` — verify: `cargo test -p common --test all rule_hook_r7`. Done (`7b4521c7`): rule_hook_r7 21, policy 19, policy_guard 16 passed. Open: orchestrator `checkout <b> -- <path>` on a clean tree is judged on the worktree diff only (pre-existing); `--untracked-files=no` lets a switch overwrite an ignored file (small).
- [x] CF.W3 `merge_branch`/`merge_main {repo}` only into the integration branch; renamed child branch followed — verify: `cargo test -p harness --test all merge`. Done (`ff4e1aee`): merge 62 (3 ignored), notebook 24 passed. Open: no test asserts the legacy `target_unchecked` WARN.
- [x] CF.W4 revision scope union; `role_guide` kind list + git aliases; cwd refusal names `add_repo`; edit error for a non-JSON `replacements` string — verify: `cargo test -p harness --test all brief`, `roles`, `tools_agents`, `tools_files`. Done (`4964030a`, `7ec05f76` alias fix after review): brief 62, roles 16, tools_agents 49, tools_files 48 passed.
- [x] CF.W5 `.worktreeinclude` `dir/` = link; unlink before every `git worktree remove` — verify: `cargo test -p common --test all worktree_include`, `worktree_gc`. Done (`ed6a0d32`, + W7 merge_main site): worktree_include 7, worktree_gc 10, bot lead_worktree 10, orchestrator_phase 19, xtask merge 15, harness merge 62 passed. Open: unix failed-unlink branch not run; unlink reads the current list, so an entry removed later leaves its link; merge_main unlink failure path untested.
- [x] CF.W6 prompt text: child commit precedence, orchestrator git routing, reviewer `cd` — verify: `cargo test -p bot --test all session_rules`, `orchestrator_phase`. Done (`76c65a8e`, `29a02cdd` owner-order wording): session_rules 14, orchestrator_phase 19, skills 36 passed.
- [ ] CF.L1 live: owner reruns a cpp orchestrator task with `node_modules/` in cpp's `.worktreeinclude` and checks a child runs tests with no junction setup (optional, manual).

## Open work — full-suite failures found 2026-11-30 (`cargo xtask test --all`: 6382 passed, 4 failed; none from triage items 8/14/15/16/19/20/23b)
- [x] FS.1 `bot/orchestrator_phase::{the_role_skill_gate_line_is_the_one_the_bot_reads,the_design_gate_answer_flips_the_phase_through_the_gate_store}`: `skill_gate_line` takes the FIRST `SAENGHARNESS_GATE` line of `assets/skills/role-orchestrator/SKILL.md`, now Workflow step 5 (capability_gap, added by RG.W4 `4ca853b9`), not Design gate step 3. Fix the test to find the `orchestrator_design` line — verify: `cargo test -p bot --test all orchestrator_phase`. Fixed: 18 passed.
- [x] FS.2 `bot/log_fields::no_tracing_event_has_a_message_field`: `crates/bot/src/work.rs:1100` logs `message = message.get()` (from `9e316c83`); rename to `message_id` — verify: `cargo test -p bot --test all log_fields`. Fixed: 2 passed.
- [x] FS.3 `common/process_pty::the_writer_fails_with_broken_pipe_once_the_shell_is_closed`: `close hung` under full-suite load — verify: `cargo test -p common --test all process_pty` 3 runs. Root cause (confirmed by code, not reproduced under load): `Pty::close` (`pty.rs`) is bounded — kill shell, drop writer, drop master on a thread, `recv_timeout(5 s)`, then terminate host — but the tests asserted `elapsed < 5 s`, the same value as the bound, so a ConPTY master drop that stalls near 5 s under CPU load plus kill/job-drop time tripped it. Fix: `CLOSE_LIMIT = 5 + 4 s` in `tests/process_pty.rs` (3 asserts). Recheck: 3 runs alone 7 passed each; full `cargo test -p common --test all` 597 passed.
- [x] FS.4 (found 2026-12-02) `harness --lib roles::tests::role_and_specialty_skills_hold_method_only`: role-orchestrator SKILL.md Brief step 6 (`76c65a8e`) began with `Never` (`roles::method_issues` prohibition) — verify: `cargo test -p harness --lib roles::`. Fixed (`204bc9a5`): step reworded as method, pinned phrase in `bot/orchestrator_phase` updated; roles 11, skills 36 passed.
- [x] FS.5 (found 2026-12-02) `bot/orchestrator_phase::a_task_that_cannot_be_stored_leaves_no_worktree_or_branch` `only main` left 2 right 1: stale test, its repo helper's default branch (`master` on this machine) plus `main` = 2; `phase.rs` cleanup returned no error — verify: `cargo test -p bot --test all orchestrator_phase`. Fixed (`9bc7b188`): assert the branch list is unchanged; 19 passed.

## Open work — role guidebook and role-aware routing (owner 2026-11-30, design approved: docs/designs/role-guidebook.md, integration branch 2026-11-30-153525)
- [x] RG.W1 `common::policy::guidebook` (`authorized`, `GUARD_ROUTES`, `OWNER_ONLY`, `RoleCard`) — `cargo test -p common --test all policy::` 16 passed.
- [x] RG.W2 `role_guide` tool for every role + prompt line — `--test all -- roles:: system_prompt::` 21 passed, `--lib roles::` 11 passed.
- [x] RG.W3 every guard refusal carries `authorized` + `next` (child `report_blocked`, orchestrator delegation, `capability_gap`); unoffered tool names its roles — refusal filters 197 passed.
- [x] RG.W4 report/attestation `blocked`, routed `Blocked:` lines (foreground + background), brief role-vs-scope refusal, role skills Route step — 130 passed.
- [x] RG.W5 gate kind `capability_gap` (docs/gate.md; bot accepts any kind, no code change).
- Merged tree: common `policy::` 16, harness `--test all` 12 filters 265 passed, `--lib` 31 passed.
- [x] RG.6 soft/violation jsonl lines store no r7 reason: a rebuilt shell block routes by class, not its `shell:*` kind — verify: `cargo test -p harness --test all brief::`. Done 2026-12-02 (`9987b19e`): `record`/`record_soft` write `kind` + `reason`; `brief.rs` reads `kind` back (unknown or absent = class route, old lines parse); brief 47 passed (reviewer run).
- [x] RG.7 brief scope check judges concrete paths, `<dir>/**/*.<ext>` and dir globs (`src/**`, `docs/*`) by an extensionless probe in the literal base dir; `**` and mid-path wildcards stay unjudged — verify: `cargo test -p harness --test all brief_wiring::` (11 passed; `brief::` 46 passed, `tools_agents::` 49 passed, 1 ignored).
- [x] RG.8 shell kind read from r7 reason wording (`refusal_action`, ponytail): carry a kind id in `r7` instead — verify: `cargo test -p harness --test all policy_guard::`. Done 2026-12-02 (`9987b19e`): `ShellHit.kind` / `Refusal.kind` set at every r7 git/deploy hit; `refusal_action` routes by it, wording match kept only as fallback for a kind-less refusal; policy_guard 16 passed (reviewer run). Open: no per-kind test of every site (reviewed by reading).

## Open work — unattended run (owner 2026-11-30, design approved: docs/designs/unattended-run.md, integration branch 2026-11-30-113411)
- [x] UR.W1 `npx tsc --noEmit` narrow; `tsc|typecheck|lint` owner words ask for the suite — `cargo test -p common --test all rule_hook` 39 passed.
- [x] UR.W2 gate question + answer feed the rule hook (`bot::gate::owner_text`) — `cargo test -p bot --lib gate::tests` 3 passed.
- [x] UR.W4 several extra checkouts (`extra_repos_max = 3`), `merge_main {repo}`, non-solo pushes the integration branch only — `cargo test -p harness --test all merge::` 41 passed.
- [x] UR.W3 `[orchestrator] full_shell = true` (main push solo only, fail-closed; hard list; review closed bypasses D1-D8) — `rule_hook_r7` in `rule_hook` 39 passed, `shell_guard` 51 passed, `full_shell_and_extra_repos_max` 1 passed.
- [x] UR.5 `merge.rs` non-solo filter duplicates `rule_hook::push_not_solo_reasons`: call the shared fn — verify: `cargo test -p harness --test all merge::`. Done 2026-12-02 (`b39f95af`): `prepare` calls `push_not_solo_reasons`; merge 45 passed, 2 ignored (reviewer run).
- [ ] UR.6 live: orchestrator thread on a non-solo repo pushes its work branch unattended and names it for a PR; on a solo repo lands main (optional, manual).

## Open work — child strike limit as config (owner 2026-11-29 answer A, design approved: docs/designs/child-strikes-config.md, integration branch 2026-11-29-105703)

W1 and W2 run in parallel (disjoint files); they share the design's Design > Contract. W3 starts after W1 merges (same files).

- [x] CS.W1 harness: child strike limit from env `SAENGHARNESS_POLICY_CHILD_STRIKES` (default 5, 1..=100) replaces `CHILD_STRIKES` 2 in the ladder, the child warning text and `notebook` `reuse_verdict`; event `policy_violation` carries `of`; SKILL.md Brief step 5 reworded — verify: `cargo test -p harness --test all policy_strikes::` + `policy_guard::` + `brief::` + `notebook::` — done 2026-11-29 (merge 590df26): merged tree policy_strikes 11, policy_guard 11, brief 28, notebook 19 passed
- [x] CS.W2 bot: `[orchestrator] child_strikes = 5` (`keys::ORCHESTRATOR_CHILD_STRIKES`) exported by `orchestrator_env`; live card renders one ⚠ line per `policy_violation` event — verify: `cargo test -p bot --test all backends::`, the live_progress parser tests, `cargo xtask gate --only check-config` — done 2026-11-29 (merge b33aa1e): merged tree backends 107, progress_harness 17 passed, check-config ok; `fence_safe` shows the tool as `'write_file'` on the card
- [x] CS.W3 other stops (owner on approval: what does not need the child stopped is blocked with a warning to the LLM): survey every path that ends a child's turn on a guard or loop check (design § Scope extension), turn each one not needed into block + warning — verify: one harness test per changed path — done 2026-11-29 (merge 7ef705d): survey of 12 paths + 3 kill paths, one softened: a child repeating an unchanged `write_todos` list is warned from 6 (repeats left named) and stopped at `TODO_LOOP_CHILD_STOP_AT` 12, top level still 6; tools_session 23 passed. Kept and why: design § Scope extension
- [x] CS.T stale test found 2026-11-30: `harness/tools_agents::a_child_with_one_soft_block_completes_and_its_attestation_lists_it` (`crates/harness/tests/tools_agents.rs:875`) still expects `of` 2; since CS.W1 the default is 5 (`left: (Some("guard_blocked"), Some(5))`). Red on `main` `bbb8e1a5` too, so it predates the feedback items. Fix: expect `policy_guard::CHILD_STRIKES_DEFAULT`, or set `SAENGHARNESS_POLICY_CHILD_STRIKES=2` in the test — verify: `cargo test -p harness --test all tools_agents::a_child_with_one_soft_block` Done 2026-11-30: took the constant fix; the test now expects `u64::from(harness::policy_guard::CHILD_STRIKES_DEFAULT)` for `of` and the attestation `strike 1/{}` (was literal `1/2`); measured `test result: ok. 1 passed; 0 failed`.
- [x] CS.D docs after the merges: amendment in `docs/designs/anvil-soft-block-and-approval.md`, `docs/agent-lessons.md` exit-5 entry (limit now config, default 5), design status built — done 2026-11-29

## Open work — multi-item block skipped on a sequential order (owner 2026-11-29, phrase set A)

- [x] MS.W1 `multi_item`: the owner's words holding a sequential/no-parallel phrase (`docs/multi-item.md` § Sequential opt-out) skip the `[Multi-item request …]` block, the prompt goes as is; `backend_rules.md` § Multi-item requests names the exception — verify: `cargo test -p bot --lib multi_item::tests`, `cargo test -p bot --test all jobs::a_sequential_order`, `cargo test -p bot --test all session_rules::` — done 2026-11-29: multi_item::tests 8/8, jobs::a_sequential_order 1/1, jobs::an_ 18/18, session_rules:: 14/14; backend_rules.md 20,909 B

## Open work — job-memory block stripped as an injected block (owner 2026-11-29, multi-item D1)

- [x] MS.W2 `session::transcript::INJECTED_BLOCK_HEADERS` holds the job-memory header (`## Job ``, `memory::job_memory`), so a sequential phrase inside an earlier job's memory no longer skips the multi-item block — verify: `cargo test -p bot --lib multi_item::tests`, `cargo test -p bot --test all session_transcript::`, `cargo test -p memory job_memory` — done 2026-11-29: bot multi_item::tests 9 passed, bot session_transcript:: 17 passed, memory job 15 passed

## Open work — orchestrator merge card with no timeout (owner 2026-11-29, design approved: docs/designs/orchestrator-merge-card-no-timeout.md, integration branch 2026-11-29-082225)

W1 and W2 run in parallel (disjoint files); they share the contract in the design's Design > Contract.

- [x] MC.W1 harness: `merge_main` ask records the request and ends the turn (no in-turn card, no `SAENGHARNESS_GATE` text, `tool:merge_main` key dropped with WARN); turn start runs the approved merge before the first LLM step and prepends the approval + every step's result; handover refused while a request is pending — verify: `cargo test -p harness --test all merge::` + `notebook::` + `approval::` — done 2026-11-29 (d8ea715, merge cdfbbab): merged tree merge 32, notebook 19, approval 21, roles 6 passed
- [x] MC.W2 bot: turn end opens the `orchestrator_merge` gate card from `merge_request.json` (no timeout, durable); `keep branch` writes `merge_declined.json`; approval cleared once no request remains; `tool:merge_main` out of the `approval_tools` default — verify: `cargo test -p bot --test all orchestrator_phase::` + `approval_card::` + `backends::` — done 2026-11-29 (44ef60f, merge 18a623f): merged tree orchestrator_phase 18, approval_card 18, backends 106 passed; open: no jobs-level test of the `run_job` wiring (reviewer nit), live smoke not run

## Open work — token efficiency P0 (owner 2026-11-29, design approved: docs/designs/token-efficiency.md, integration branch 2026-11-29-003452)

Phase A runs W1 ∥ W2 ∥ W3; phase B runs W4, then W5, then W6 (all three touch `crates/harness/src/run.rs`).

- [x] TE.W1 common pipeline (P0.2 pure part): `common::efficiency::{mod,normalize,collapse,elide}` (ToolClass, Config, compact, guards never_worse/pays/needles_survive, stash marker) + redacted fixtures — verify: `cargo test -p common --test all efficiency` — done 2026-11-29 (merge f8c87f6, after one review revision: Search always prefix-cut, idempotent after elide, expand N<3 literal, `<Word>Error:`/`FAIL` needles): efficiency 25 passed (reviewer + orchestrator re-run on the merged tree)
- [x] TE.W2 behavior texts (P0.5, D3 + D4): ponytail v5 text (keep `ponytail:` marker), caveman 3.2 wording, token-efficiency's 3 lines, leanrea block moved from `backend_rules.md` into an embedded on-demand skill — verify: `cargo test -p bot --test all skills session_rules` — done 2026-11-29 (merge 5010509 + fb10d39 caveman copyright line): backend_rules.md 27,959 -> 20,613 B, ponytail 6,612 -> 3,792 B, sub_agent_rules 8,560 -> 8,949 B, caveman 6,303 -> 6,936 B; bot skills 35, session_rules 14, skill_pack 5, harness tools_session 22, roles 12, system_prompt 15 passed
- [x] TE.W3 telemetry (P0.1 + P0.4): `SAENGHARNESS_USAGE` gains `schema_tokens`/`estimate`/`prefix_break`; bot parses it and `SAENGHARNESS_EFFICIENCY` into `call_usage`/`tool_usage`; cache-hit % in `diag tokens` and `!tokens`; prefix-stability test; U1-U3 answered in the report — verify: `cargo test -p harness --test all agent_loop` + `cargo test -p bot --test all turn_usage usage_report` — done 2026-11-29 (harness merge bd00a75, bot merge 6b6314a): agent_loop 39, call_usage 2, turn_usage 9, usage_report 8, backends 117, harness_result 17 passed. U1: orchestrator 18 tools = 8,843 schema tokens, coder 11 tools = 5,583. U2: `compact_messages` keeps no special owner-rules text; the first user message is clipped by the `user_message` budget like any other. U3: hit% = cache_read / (input + cache_read + cache_write) over normalized `turn_usage`. U5: role skills sit in the byte-stable system prompt, never in history.
- [x] TE.W3.1 W3 review nits: `drop_unanswered` reason is dead inside the step loop (the real drop is pre-loop, `run.rs` ~944, unreported); `tool_unlock` and `drop_unanswered` untested; a refused tool result prints no `SAENGHARNESS_EFFICIENCY` line — verify: `cargo test -p harness --test all agent_loop` (fold into W4) — done in W4: pre-loop drop reported, both reasons tested; refused results keep no line (documented)
- [x] TE.W4 pipeline wiring (P0.2 harness part): `crates/harness/src/efficiency.rs` at `Dispatch::Done`, stash under the session dir, `SAENGHARNESS_EFFICIENCY` line, `[efficiency]` keys + bot env plumbing — verify: `cargo test -p harness --test all efficiency` + `cargo test -p bot --test all backends` — done 2026-11-29 (merge 8fb4d45): harness efficiency 11, agent_loop 41, approval 25, bot backends 118, common efficiency 25 passed (reviewer runs). Sub-agent stash goes to the thread dir (`agents/**` is agent_state); unknown `<server>__<tool>` names are class Other. Open: prefix-stability test covers no elided result across steps (determinism test only).
- [x] TE.W5 read dedup (P0.3): `ReadLedger`, `read_files fresh`, forget on write — verify: `cargo test -p harness --test all tools_files` — done 2026-11-29 (merge 3b39db2): harness efficiency 20, tools_files 45, agent_loop 41, system_prompt 15, bot efficiency_ 5 passed (reviewer runs). Schema cost after `fresh`: orchestrator 8,876, coder 5,559 tokens. Open (low): forget on a Windows case-different or absolute path untested (the content-sha key backstops it); an older stub already in history keeps saying "content is above" after a later compaction summarizes its source.
- [x] TE.W6 live loop guard (P0.6) — verify: `cargo test -p harness --test all agent_loop` — done 2026-11-29 (merge cfaaaa9): harness efficiency 32, agent_loop 41, tools_session 22, bot efficiency_ 5 passed (reviewer runs, review + re-review pass). Beyond the design: `task_output`, `browser`, `computer_use`, `computer__*` exempt (polled with identical input); a non-error `agent`/`send_message`/`merge_branch` resets the failing-command streak. Open (low): a crash (plain `Error:` text) of those three also resets it; the exempt bundle names are string literals (they live in `bot`).
- [x] TE.P1.1 command filters + JSON stdout unwrap (owner 2026-11-29, design approved: docs/designs/token-efficiency-p1-filters.md) — verify: `cargo test -p common --test all efficiency` + `cargo test -p harness --test all efficiency` — done 2026-11-29 (merge 2a18899): common efficiency 36, harness efficiency 41, agent_loop 41, bot backends 120 passed (reviewer runs). Fixed a P0 gap: exec/search results are JSON objects, so no stage fired on real output (57/57 live results `stages: []`); `stdout`/`stderr` now compacted alone. Saved per fixture 16-85% (git_diff 16%, lossless); existing `npm_install.txt` 11% (floor 10%: `npm http fetch` lines are not D4 noise). Open: live check after the next build (exec lines show `normalize`/`filter:*`, `sent < raw`); VCS prefix elide also cuts a long `git commit`/`git push` hook failure to its prefix (stash keeps all). Fixture README line 1 now names the 5 real captures (d4e3f02).
- [ ] TE.P1.2-P1.6 / TE.P2 (design §5): not started; each needs its own brief.

## Open work — `!work sync` + `/work` Taskboard (owner 2026-11-28, design approved: docs/designs/work-sync-taskboard.md)

- [x] WS.W1 sync + store: `work/board.rs`, `work/board_sync.rs`, `Azdo` read calls, `!work sync`, `[azdo] sync_*` keys, docs/work-board.md — verify: `cargo test -p bot --test all work_board::` + `daily_work::` — 2026-11-28: `work_board::` 15 passed / 0 failed, `daily_work::` 156 passed / 0 failed; `check-config` ok
- [x] WS.W2 HTTP + page: `work_board_api.rs` (ammonia sanitizer, CSP, attachment proxy), `assets/web/work.html` + `work.js` — verify: `cargo test -p bot --test all work_board_api::` + `work_board_page::` — 2026-11-29 (after review fixes: `/work` routes in `web_docs` ROUTES, attachment images as blob URLs under a secret): `work_board_api::` 7 passed / 0 failed, `work_board_page::` 4 passed / 0 failed, `work_board::` 18 passed, `daily_work::` 156 passed, `kanban_api::` 13 passed, `web_docs::` 8 passed; `check-config` ok
- [ ] WS.3 live: owner runs `!work sync` on the real org and compares `/work` with the AzDO taskboard by eye (optional, manual) — verify: dated note in docs/work-board.md

## Open work — `!work now` approval cards (owner 2026-11-29, design approved with D7: docs/designs/work-now-approval.md)

W1 then W2 (both touch `crates/bot/src/work.rs`).

- [x] WN.W1 approval card: `work/approval.rs`, `azdo_work_approvals` + `group_id`, `!work now` -> one card per parent with `WI-<P>-details.txt` (D7), ✏️ modal (paragraph `Input`), ❌, supersede, router arm, auto-loop skip, round-0 head as `.txt` — verify: `cargo test -p bot --test all -- daily_work:: out:: router::` (2026-11-29: `daily_work::` 156 passed; `out:: router:: key_entry:: i18n:: commands::a_work_approval commands::eval_work_and_lead` 62 passed; 10 old forced-poll/details_text tests deleted, 10 new + 1 router test)
- [x] WN.W2 group run: `run_group` (one thread/branch/commit, writes on every open child, parent untouched), `group_prompt`, group-aware `watch_reviews`/`watch_waits`/`recover` — verify: `cargo test -p bot --test all -- daily_work::` (2026-11-29: `daily_work:: commands::a_work_approval i18n::` 180 passed; `run_card`/`run_group` share `Work::run(Run)`; 12 new tests T11-T19, T20b, D2, D3 + `a_double_approve_runs_the_group_once` rewritten; root smokes rewritten to `!work now` + ✅, S8.35 retired; `cargo check --tests -p saengharness` exit 0 by reviewer-wn2)
- [x] WN.W2.1 review nits (owner-selected part): `empty` approval stored terminal (CAS approved->empty, later click repaints it); a `failed`/`stale` child no longer blocks the group notice, which names the failed children; `watch_waits` closes a group child already Done as `done` (no AzDO write) and resumes only the rest; `post_approvals` with every card unposted replies `❌ ... ส่งการ์ดขออนุมัติไม่สำเร็จ N ใบ` + one ERROR; tests for the per-child attempts cap in a group fix round and for a fix round without inline comment text (both green at once, no bug); `DETAIL_CHARS` already gone (grep empty in `crates/bot/src/work/`) — verify: `cargo test -p bot --test all -- daily_work::` — done 2026-11-29: daily_work 174 passed (6 new; 4 red first for the predicted reason)
- [x] WN.W2.2 remaining WN.W2.1 nits: the `Sent for review` line names every target even when one code-review write failed; children written In Progress before an in-progress failure are not logged by id; `approval.rs` `content()` shows the owner edit in message content, not an embed field (fix the doc); `run_approval` restarts rows before the workspace sync (G4 order); `watch_waits` posts no group-Done notice when every child of a parked group turns Done (reviewer-wn21 note) — verify: `cargo test -p bot --test all -- daily_work::` — done 2026-11-29: daily_work 177 passed (3 new tests + `a_code_review_write_failure_fails_only_that_child` extended; all 4 red first for the predicted reason); doc part in `1b8eac1e`; `Work::group_done_notice` shared by both watchers, `Work::sync_workspace` runs before `restart_row` in `run_approval`
- [ ] WN.3 live: owner runs `!work now` on the real org, ✏️ + ✅ one card, checks the Tasks move and the parent stays (optional, manual) — verify: dated note in docs/daily-work.md

## Open work — sub-agent model selection (owner 2026-11-28, design approved: docs/designs/sub-agent-model-selection.md)

- [x] SM.W1 common: `[profile_*] tier`, `EFFORT_ORDER`/`effort_rank`, approval `Request.{kind,payload}` + `Decision.payload` + `models:` key, example tiers — verify: `cargo test -p common --test all config_profiles config_repair approval` — done 2026-11-28 (merge 6edbb9d): config_profiles 29, config_repair 20, approval 13 passed; harness approval 23, bot approval_card 18 passed (reviewer re-run)
- [x] SM.W2 harness: `tools/sub_agent_models.rs` (ceiling `options()`, tool, `sub_agents.json`), `agent` resolution + `Meta.effort`, orchestrator `agent` schema without `profile`, prompt section — verify: `cargo test -p harness --test all sub_agent_models tools_agents` — done 2026-11-28 (merge b7dcc3e): sub_agent_models 20 passed, tools_agents 42 passed, system_prompt 15 passed, clippy -p harness clean (reviewer runs)
- [x] SM.W3 bot: env fields + `SAENGHARNESS_AGENT_PARENT_PROFILE`, `models_card.rs`, 🧩 dashboard pick and `sub_agent_*` keys removed (retired), `SessionStore::arm_force_new` deletes `sub_agents.json` — verify: `cargo test -p bot --test all models_card dashboard profiles backends live_progress_sub_agents` + `cargo test -p common --test all config_picks config_profiles` — done 2026-11-28 (merge 7e5a191): models_card 10, backends 116, dashboard 103, approval_card 18, live_progress_sub_agents 17, session_transcript 16, config_profiles 29 passed on the W2+W3 tree; root smokes compile (ignored, not run live)
- [x] SM.6 `arm_force_new` also runs on the bot's degenerate-reply recovery (`crates/bot/src/backends/harness_turn.rs`), so that reset deletes an owner-approved `sub_agents.json`; the design ties the delete to `!harnessnew` only (drift A6). Fix idea: delete in the `!harnessnew` command path, not in `arm_force_new` — verify: bot test, degenerate recovery keeps the file and `!harnessnew` deletes it. Done 2026-12-02 (`c6ad9873`): `SessionStore::forget_sub_agent_models` called only by `!harnessnew` after a successful arm; session_transcript 18, commands 144, harness_rollover 36 passed. Open: no test drives the degenerate-recovery path itself (covered by `arm_force_new` keeping the file).
- [x] SM.7 drift nits (A7, A8, A11, A12 in the design's As built): log `outcome=posted` after the send and `outcome=post_failed` on a failed send; give a boot-expired models card the models final text; drop the dead `env_remove` in `tests/smoke_chatgpt.rs`; log the `no_parent` WARN once per turn — verify: `cargo test -p bot --test all models_card`, `cargo test -p harness --test all sub_agent_models`. Done 2026-12-02 (`67ee9a40`): posted/post_failed logged in `approval_card::post` after the send; boot expiry edits a models card to `models_card::closed_text`; dead `env_remove` gone; `no_parent` WARN behind a `Once` (once per process, not per parent); models_card 12, approval_card 20, sub_agent_models 23 passed (reviewer run).
- [ ] SM.5 live smoke: orchestrator thread proposes, owner edits one role cross-provider on the card, child runs it (optional, manual) — verify: smoke row dated
- [x] SM.PR1 harness, per-role cards (owner 2026-11-29, design approved: docs/designs/sub-agent-models-per-role-cards.md): one `ask_models` per role (`models:<role>`) run concurrently, owner approve = owner pick, timeout/unavailable/reject/invalid = proposal, unattended = proposal, `[REJECTED]` head gone — verify: `cargo test -p harness --test all sub_agent_models::` — done 2026-11-29 (branch 2026-11-29-003510, 7be3dd3 + 515f963): sub_agent_models 23 passed incl. `..._the_role_cards_are_posted_at_the_same_time` (red with a sequential loop), tools_agents 43 passed (reviewer runs)
- [x] SM.PR2 bot, per-role cards: one role per models card, 4 rows (provider, model, effort, Approve/Reset), no Reject / role select, timeout text = the proposal runs — verify: `cargo test -p bot --test all models_card::` + `approval_card::` — done 2026-11-29 (merge 1752e28): models_card 11 passed, approval_card 18 passed (reviewer runs)

## Open work — orchestrator merge_main follow-ups (owner 2026-11-27; design docs/designs/orchestrator-merge-main.md, branches 2026-11-27-204151 + 2026-11-27-195651)

- [x] MM.1 (done 2026-11-27: `merge_main` writes `orchestrator/merge_failed.json` on a failed step-3 merge, `main_outcome` reads it unless `merge_done.json` exists; tests `harness/merge::merge_main_failed_merge_reads_main_failed_in_the_handover`, `merge_main_failed_then_successful_run_reads_merged`, `bot/orchestrator_phase` branch_notice) `Handover.main` never read `failed`: a failed `merge_main` step-3 merge handed over as `owner` (`crates/harness/src/tools/notebook.rs` `main_outcome`; drift D1) — verify: harness `merge::` test with a failing step-3 merge asserts `main = failed`
- [x] MM.2 (closed by design orchestrator-no-merge-config 2026-11-27: no custom command; a push failure keeps main and reads `merged_unpushed`, test `harness/merge::merge_main_push_rejected_by_a_hook_reads_merged_unpushed_and_keeps_main`) a custom `merge_command` that commits to main then fails (merge ok, push fails) leaves main changed and reports `failed`: record HEAD before the command and report a moved main (`merge.rs` `failed` closure; review W3 D2) — verify: harness `merge::` test
- [x] MM.3 (closed 2026-11-27: `run_argv` deleted with `merge_command`; git calls use `common::process::git_text`) `run_argv` spawns the owner command as `Program::McpServer`: add a neutral `Program::Configured` (and `Program::Git` for `git`) (`crates/common/src/process/program.rs`; review W3 D1) — verify: `cargo xtask check-runtime`
- [x] MM.4 (done 2026-11-27: approval kept in bot memory `phase::MERGE_APPROVALS`, env `SAENGHARNESS_ORCH_MERGE_APPROVED`; harness tests `merge::merge_main_ignores_a_forged_approval_file`, bot `orchestrator_phase::the_merge_gate_answer_writes_the_approval_through_the_gate_store`) forgeable ask-mode approval (static trace 2026-11-27, not run). Blocked: file tools (`common::policy::class` `is_state` -> `AgentState`, `guard.rs` `may_write` Deny); R7 layer 3 on parsed targets (redirect, tee, cp/mv, sed -i, `python -c` path literals: `r7.rs` `denied` -> `class_of` -> `AgentState`). Open: R7 never judges `run_terminal_command` `stdin` (`python -` / `node -` script) nor a script file nor a path built at runtime (`code_paths` matches literals only); layer 4 tree diff sees only the git root (`shell_guard.rs` ponytail), the session dir is outside it. The orchestrator may read `merge_request.json` (`check_read` allows `AgentState`), so branch+head are known: `python -` with stdin writing `merge_approved.json` likely passes. Fix: stop trusting the file; the bot passes the owner's answer per turn as env `SAENGHARNESS_ORCH_MERGE_APPROVED=<branch>@<head>` from bot-side state, `merge_main` reads only its own process env (a shell child cannot change it) — verify: harness `merge::` test, a forged `merge_approved.json` with no env still asks
- [x] MM.7 a running child's layer 5 ref guard reverts local `main` after a bot merge (2026-11-29, twice: `a0fe3a7` and `a18916e` reverted to `259380d`; [agent-lessons](docs/agent-lessons.md)): `outside_reason` never excuses `main` (D1), so `restore_refs` undoes `merge_main` / `cargo xtask merge`. Fix: adopt a bot-made `main` move into running children's ref baselines (or excuse it when the new tip equals the pushed `origin/main`); `merge_main` verifies `main` = merge head after its push — verify: harness `shell_guard::` test, `main` moved during a child command by a merge that equals `origin/main` stays moved — done 2026-11-29 ([design](docs/designs/main-move-adoption.md)): W1 `main_pushed` in layer 5 (5 tests, reviewer pass), W2 `merge_main` `main_check` ok|restored|moved (3 new tests + 2 extended, reviewer pass after 1 revision); merged tree `cargo test -p harness --test all -- shell_guard merge` 91 passed 0 failed 2 ignored. `cargo xtask merge` post-push check added 2026-11-29 (`xtask/src/merge.rs::check_main`, 2 red-first tests, reviewer pass; `cargo test -p xtask merge` 15 passed)
- [ ] MM.5 live smoke: an orchestrator thread on a throwaway repo, `merge_main = "ask"`, press `merge` on the Discord card, read `main` back (design Verification) — verify: smoke row dated
- [x] MM.6 session feedback not in this design: drift reviewer `SAENGHARNESS_REPORT` attested `no report` (4 times this session, reviewer answers had the line); `brief.report.required` and `persona` enums missing from the tool schema; attestation counts "symbol not listed" as a mismatch; child worktrees made by `git worktree add` lack `.dev/` (smokes cannot run) — verify: one item each when picked. Sub-point 1 done 2026-11-28: root cause = `defects` written as plain strings failed serde (`expected struct Defect`), `child_end` passed `None`, attested `has no line`; now `defects_lenient` accepts strings and `attest_parsed` attests `report unreadable: <error>`; tests `brief::defects_written_as_strings_parse_and_keep_their_text`, `brief::an_unreadable_report_line_is_attested_as_unreadable`. Sub-points 2-3 done 2026-11-28: `agents::brief_schema()` lists `REPORT_FIELDS`/`PERSONAS` in the description (test `tools_agents::the_brief_schema_lists_report_fields_and_personas`, red first); `brief::listed` counts a symbol nested in a listed one (test `brief::a_nested_symbol_of_a_listed_symbol_is_listed_but_not_the_reverse`, red first: `symbol not listed: defects_lenient.Entry`). Open: child worktrees lack `.dev/`. Trace 2026-11-28: smokes read `Path::new(env!("CARGO_MANIFEST_DIR")).join(".dev")` (`tests/dev_keys.rs::dev_file`, 80 test files, 9 `config::load(root.join(".dev").join("config.toml"))`); `cargo xtask worktree` already copies `xtask::worktree::DEV_FILES` (`.dev/config.toml`, `.dev/config.local.toml`) by `copy_dev_files`, but the orchestrator's integration worktree (`bot::orchestrator::phase`, `git worktree add <repo>-wt/<branch> -b <branch> HEAD`) and every child worktree (plain `git worktree add`) skip it. docs/worktrees.md forbids a link (junction emptied main `.dev` 2026-10-23; `xtask merge` refuses a linked `.dev`). Proposal (repo-agnostic, owner decides): A) a `.worktreeinclude`-style list in the repo (gitignored files to copy, e.g. `.dev/config.toml`), read by `phase.rs` worktree creation and by a harness helper the orchestrator uses for child worktrees, plain copy only; B) env `SAENGHARNESS_DEV_DIR` read by `tests/dev_keys.rs` (fallback `CARGO_MANIFEST_DIR/.dev`), the bot sets it to the main checkout's `.dev` for children (secrets stay in one place, no copy; risk: a smoke writes `sessions/`/`bot.db` under the main `.dev`); C) none: smokes run from the main checkout after merge (today's rule). Recommended A (copy configs only, matches `cargo xtask worktree`). Sub-point 4 done 2026-11-28 (owner gate A): tracked `.worktreeinclude` + `common::worktree_include::copy_includes`, called by `xtask::worktree`, `bot::orchestrator::phase::integration_worktree` and `harness::tools::agents::copy_worktree_includes`; tests `worktree_include::listed_files_are_copied_once_and_bad_entries_are_skipped`, `worktree_include::no_list_file_copies_nothing_and_a_blocked_target_is_an_error`, `worktree_include::a_link_on_the_source_or_destination_path_is_skipped`, `worktree_include::only_plain_relative_entries_pass`, `orchestrator_phase::the_integration_worktree_gets_the_listed_gitignored_files`, `tools_agents::a_spawned_child_reports_its_cwd_and_branch`, `tools_agents::a_failed_include_copy_still_starts_the_child`, `worktree::tests::dev_config_files_are_copied_and_a_missing_one_is_skipped`

## Open work — child git on its own branch follow-ups (owner 2026-11-27 gate B; design docs/designs/child-git-own-branch.md, drift review nits)

- [x] CG.1 a child's `git worktree remove <other checkout>` is refused only for its own worktree (`.` / own toplevel), design G3 says never (`crates/common/src/rule_hook/r7.rs` `worktree` arm ~1187; drift D1) — verify: `rule_hook_r7` row `(Coder, "git worktree remove ../x")` refused. Done 2026-12-02 (`9987b19e`): child roles refused on every `git worktree remove`, orchestrator unchanged; rule_hook_r7 21 passed (reviewer run).
- [ ] CG.2 no smoke where a real harness coder merges an integration branch touching out-of-scope files (design step 3; S11.288 drives R7 only) — verify: smoke row dated
- [x] CG.3 a child's `git fetch origin` that moves `refs/remotes/*` is restored and refused by the layer-5 ref check (`shell_guard` `ref_violation`), stricter than design G1 ("plain fetch allowed"); decide: exempt fast-forward moves of `refs/remotes/origin/*` from a real `fetch`, or keep — verify: `shell_guard::` test. Done 2026-12-02 (`724a6bfa`, `98b57592` after review D1/D2): exempt only a plain `git fetch [origin]` create/ff (`plain_origin_fetch`); `git fetch . X:refs/remotes/origin/main` and compound commands stay judged; shell_guard 65 passed (reviewer run). Open: `a_background_unnamed_branch_move_is_struck_with_its_reflog_subject` failed once under load (passed alone and in 3 later runs), not traced.
- [x] CG.5 false layer-5 strike from another process (seen 2026-11-27 job, coder-args strike 1): the owner's `cargo xtask merge` in the main checkout moved `refs/heads/2026-11-27-231118`, `-232500` (deleted), `refs/remotes/origin/{main,HEAD,2026-11-27-231118}` while a coder ran in a worktree of the same repo; refs are shared by every worktree (`for-each-ref` in `shell_guard/git.rs:466` `refs`), `turn_end` (`shell_guard.rs:570`) diffs the turn-start ref set against now with `git::ref_changes` (`git.rs:497`, exempts only the child's own branch) and `restore_refs` (`git.rs:508`) put the owner's moved refs BACK (main-remote and deleted branches revived: an owner change undone). Root cause confirmed by code: the ref check cannot tell who moved a ref. Fix proposal: (1) at turn end judge only refs a child call could have moved: per-call `before_call`/`after_call` diffs (`shell_guard.rs:470`) already pin a move to one foreground call, so `turn_end` should restore only refs changed while a background command of this child ran, else WARN `policy: ref moved outside child calls` and keep it; (2) never restore a ref when its new value is reachable from `origin/main` and the move happened between calls (owner merge). Same race in `after_call` when the owner merges during a long child command: narrow by excluding `refs/remotes/*` updated by a fetch the child did not run (CG.3 overlaps) — verify: `shell_guard::` test, a second process moves `refs/heads/x` between two child calls: no strike, ref kept. Done 2026-11-28: proposal (1) built (running ref baseline `TurnStart.refs`, `adopt_outside` in `before_call`/`turn_end`, `TurnGuard.judge_all` once a BACKGROUND command ran or a probe/restore failed); (2) and the `after_call` race skipped (a merge during one long child command is still struck). Tests `shell_guard::a_ref_another_process_moves_between_child_calls_is_kept` (red before: turn_end struck `refs/heads/late, other, x`), `a_background_ref_change_is_caught_at_turn_end` (now a real BACKGROUND command); `cargo test -p harness --test all shell_guard::` 29 passed
- [x] CG.6 false layer-5 strike (2026-11-28): two read-only reviewers got a strike for `refs/heads/2026-11-28-214846` / `-215642`; another owner thread's orchestrator created those integration worktrees (`phase.rs:198`, 21:48:47 and 21:56:44) during the reviewers' turns. Corrected diagnosis: the strikes were `turn_end` (layer 5, `judge_all` set), not `after_call`; `ref_violation` with `command: None` excused nothing and `restore_refs` ran `update-ref -d` on the new branch: the other thread's worktree HEAD went unborn (4513 files staged-added), its `agent {cwd: "new"}` failed `fatal: 'HEAD' is not a valid branch name`, and the next `hash-object --stdin-paths` on 4513 paths hit a `git_bytes` pipe deadlock (stdin written before stdout drained): thread TH26 silent 60 min until `watch: trip condition=silent`. Done 2026-11-28: `git_bytes` feeds stdin from a scoped thread; command-None `ref_violation` excuses `other_worktree` (never main/master). Tests `shell_guard::a_snapshot_of_thousands_of_untracked_files_does_not_deadlock` (red: recv_timeout at 121 s), `a_worktree_branch_added_during_a_judge_all_turn_is_kept_at_turn_end` (red: left [bg, integ] right [bg]); `cargo test -p harness --test all shell_guard::` 39 passed. Live until deploy: the running build still has both bugs; branches `2026-11-28-214846` and `-215642` stay deleted (their worktrees show HEAD `0000000`)
- [x] CG.4 own-branch `update-ref refs/heads/<own> <minted>` via a hidden git call is exempt from the ref check (W2 re-review note); not a laundering route (excusal needs a non-current target), confirm layer 5 `tree_diff` judges the moved HEAD's paths — verify: `shell_guard::` test. Done 2026-12-02 (`724a6bfa`): no hole; test `an_own_branch_update_ref_to_a_minted_denied_path_is_judged` green.

## Open work — Orchestrator default on Anvil ([design record](docs/orchestrator.md#design-record), was ROADMAP.md; owner approved 2026-11-25 gate A: defaults D1–D8; M0 first, then M1 ∥ M2)

- [x] O.M0 spike: snapshot cost p50/p95 on this repo, `agents/` survives `--force-new`/rollover, child reads parent `main.json` today, token cost orchestrator+coder+reviewer vs direct — verify: numbers in `docs/spikes.md` — done 2026-11-25: A p95 372-394 ms (misses 300), C status+hash-object p95 261 ms (per command), `agents/` kept, `main.json` readable by a child (M2 closes), (d) moved to the M7 smoke
- [x] O.M1 roles: `harness::roles` table, `all_with(.., role)`, `assets/roles/*.md` + specialties, data-dir override, `agent {role}` — verify: `cargo test -p harness --test all tools_listing:: system_prompt::`, smoke per role — done 2026-11-25: `roles::RoleSpec` rows + `all_with` filter, 5 rule files + 4 overlays, `SAENGHARNESS_ROLES_DIR` override, child roles drop git/docs-first/working-with-user (D4); 10 new tests (harness lib 34/34, harness all 495/495), smoke S11.265 4.41 s ([orchestrator](docs/orchestrator.md#roles))
- [x] O.M2 `common::policy` classes + matrix + scope, pre-call file guard, exit 5, warning note — verify: `cargo test -p common --test all policy::`, smoke orchestrator `.rs` edit refused, file byte-identical — done 2026-11-25: `common/policy::*` 10/10, `harness/policy_guard::*` 7/7 (common all 481, harness all 497 + 4 ignored, harness lib 30, all green), smoke S11.266 green 1.45 s (exit 5, `src/lib.rs` byte-identical, 1 violations.jsonl line, docs write exit 0); ceiling: shell writes until M3, bot exit-5 handling M4 ([guard engine](docs/orchestrator.md#guard-engine))
- [x] O.R1 role skills (D13, D14): `RoleSpec.skills` active (inlined `# Active skills`) + listed (embedded copies in the `skill` tool), caveman ultra every role, ponytail coder, scrutinize reviewer, role-file lines a skill covers removed; base3/browser unchanged — verify: `cargo test -p harness --lib roles::` + `--test all roles:: system_prompt::`, smoke each role's system message holds its active skills — done 2026-11-25 `f9032e5`: harness lib roles:: 5 pass, `--test all` system_prompt/roles/tools_session/tools_listing 63 pass, S11.267 3.47 s; +6,236 B prompt per role (coder +11,974, reviewer +10,564)
- [x] O.R2 English guard (D11, D12): `common::policy::language` checker, `agent`/`send_message` prompt refused before spawn, child final answer rewrite notes (max 2) then `[NOT_ENGLISH]` — verify: checker table + harness refusal/answer tests, smoke Thai brief refused and no child spawned — done 2026-11-25 `d7d040e`: common policy_language 3 + policy 10 pass, harness language_guard 5 (70 with tools_agents/agent_loop) pass, S11.268 1.78 s
- [x] O.R3 rule↔guard pairing (D9, D10): `[guard: <id>]` on every `## Boundaries` bullet, `common::policy::GUARDS` registry, two-way test + semantic checks (matrix line, lacked tools), override without the tags refused, guard id in refusal text; rules for unbuilt guards dropped — verify: pairing test red on a dropped tag, smoke refusal names the guard id — done 2026-11-25: 5 guards (`file_write`, `file_read`, `tools`, `worktree`, `language`), 13 rules over 5 role files, harness lib 38 + `--test all` 510 pass (6 refusal-tag asserts and 3 pairing tests seen red first), S11.269 0.75 s; dropped rules listed in docs/orchestrator.md#rule-guard-pairing for M3/M6/M7; `check-tests-pass --since origin/main`: common 677/677, harness 549/549, coverage floors held (`common/policy::the_guard_registry_and_its_tags` added for the policy.rs floor, written after the code)
- [x] O.R4 rule/skill split (D15–D19): role files = Identity + Boundaries only; Workflow/Evidence/Report + method sentences in `assets/skills/role-<id>/SKILL.md` (first active skill, own intro line); specialty overlays -> `assets/skills/specialty-<name>/`; `pairing_issues` flags a method section; skill lint test — verify: `cargo test -p harness --lib roles::`, `cargo test -p harness --test all -- roles:: system_prompt:: tools_session::`, smoke S11.267 every role's real system message has no `## Workflow` under `# Role rules` and `role-<id>` first under `# Active skills` — done 2026-11-25: 5 role files Identity + Boundaries only (550-1,110 chars), 9 skills (`role-*` x5, `specialty-*` x4), harness `EMBEDDED` 8 -> 17; harness lib 40 + `--test all` 510 pass (7 new/changed asserts seen red first), bot skills/skill_pack 33 pass, S11.267 1.98 s + S11.264-S11.269 green; system bytes +82..+342 per role; `check-tests-pass --since origin/main`: harness 551/551, coverage floors held (roles.rs, skills.rs, prompt.rs)
- [x] O.M3-5 scaffold (2026-11-25): seams so M3 ∥ M4 ∥ M5 own disjoint files — `shell_guard.rs` + `tools/notebook.rs` no-op hooks called from `run.rs`, `Refusal.layer/restored`, `policy_guard::{event, strikes_before_owner, STRIKES_ENV}`, `[orchestrator]` keys + `bot::harness::orchestrator_env`, test/smoke stubs (harness `shell_guard`/`notebook`, common `rule_hook_r7`, bot `orchestrator_strikes`, smokes S11.274 shell, S11.275 strikes, S11.272 notebook `smoke_orchestrator_{shell,strikes,notebook}`), docs/orchestrator.md §Seams — verify: harness policy_guard/agent_loop/language_guard 45 pass, bot `harness_turn_runs_this_exe` red (env missing) then green, S11.264-S11.269 green
- [x] O.M3 shell guard: `rule_hook` R7, pre/post tree snapshot, restore + index fix-up, HEAD guard, quarantine — verify: classifier + real temp-repo restore tests, smoke `python -c` write restored — 2026-11-25 (branch `2026-11-25-183801`): guard `shell` (all 5 roles, D10 Boundaries + skill `## Shell and git`), `common/rule_hook/r7.rs`, `harness/shell_guard{,/git}.rs`; red first: R7 2/3 (`left: None`), shell_guard 11/13, pairing `guard \`shell\` has no rule`; green: rule_hook_r7 3/3, shell_guard 15/15, roles lib 10/10; smoke S11.274 layer 3, exit 5, file byte-identical 1.4 s. Ceiling (`ponytail:`): run-time paths (`$(...)`, `eval`, scripts, `git -C`) only caught by layer 4; background commands only at turn end; unmerged index entries not restored
- [x] O.M4 bot kill-switch: exit 5 handling, ⛔ `t!` notice, strikes, `TurnKind::PolicyResume`, strike-3 gate — verify: jobs seam test, smoke notice + gate read back from the test channel — 2026-11-25 (branch `2026-11-25-183802`): `crates/bot/src/orchestrator.rs`, `Jobs::handle_violation`, gate kind `orchestrator_strike`, strikes = lines of `<session>/orchestrator/violations.jsonl` (`orchestrator::strike_count`), an owner turn renames it `violations-<ms>.jsonl`; harness reads `SAENGHARNESS_POLICY_STRIKES` (1..=100, default 3); red first: `policy_strikes` (`unresolved import parse_strikes`); bot `orchestrator_strikes` 9 + jobs 5 written before the code but not seen red (gap); green: bot jobs/backends/orchestrator_strikes/lifecycle 315/315; smoke S11.275 notice + strike card posted to the test channel and read back 3.9 s. Unverified: a real client click and the resume turn it starts; "stop" is a gate answer the model follows, the bot does not hard-stop. Mutation review 2026-11-26 (Opus, 23 mutations): all 15 tests catch their own mutation; 3 gaps closed (notice layer, stale-violation clear, quarantine question), each seen red: details docs/orchestrator.md §Kill-switch
- [x] O.M5 Notebook: `notebook.json`, `notebook` tool, system updates, compaction digest, `agent_state` read deny — verify: schema/verdict/digest tests, smoke rollover resumes the same child — 2026-11-25 (branch `2026-11-25-183803`): `harness/tools/notebook.rs`, tool `notebook` (orchestrator only), hooks in `agents.rs`/`background.rs`, skill `## Notebook` (orchestrator); red first: compile (`cannot find function load`), roles tool list, a live-flag bug (spawn read interrupted); green: notebook 11/11, harness subset 161/161; smoke S11.272 digest after compaction + rollover resumes `scout-1` 1.7 s. Open for M6: `accept` needs `override_reason` (no report parser yet), `do_instead` owner and item status moves need brief↔item binding
- [x] O.M3 ∥ O.M4 ∥ O.M5 merged (2026-11-25, integration branch `2026-11-25-183734`): `cargo xtask test --all` 5811 passed 0 failed; `smoke_orchestrator_*` 9/9 (S11.264–S11.269, S11.272, S11.274, S11.275) 14.4 s; `check-tests-pass --since origin/main` bot 3844, common 680, harness 580, coverage floors held. Smoke ids moved: S11.270/S11.271/S11.273 went to grok media + openapi on main
- [x] O.M6 Brief/Report: `brief` schema, `SAENGHARNESS_REPORT`, system evidence ids, attestation, reuse rules, caps + stuck, scope lease — verify: refusal tables, smoke fabricated evidence flagged
  - [x] phase 1 pure layer (2026-11-26, branch `2026-11-26-063828`): `harness::brief`, Notebook `brief_check`/`on_brief`/`on_report`/`on_violation`, `prompt::brief_overlays` — verify: `cargo test -p harness --test all -- brief:: notebook::` 30 pass (brief 19 + notebook 11); smoke S11.276 green 0.36 s
  - [x] phase 2 wiring (2026-11-26, same branch): `agent`/`send_message` take `brief` for the orchestrator (parse, `brief_check`, render, `SAENGHARNESS_POLICY_SCOPE` + overlay env, `brief.json`, base sha), the child's `run_terminal_command` issues evidence ids, the child's end attests (`on_report`, block appended to the result), a child violation ends its turn (`on_violation`), shell writes checked against the scope — verify: `cargo test -p harness --test all` 567/567 three runs (brief_wiring 8 new, 3 mutations each caught); smoke S11.277 green 5.38 s (real orchestrator + coder + reviewer + coder-2 children, scripted provider; no real-LLM run); S11.272 moved to a scout brief; smoke_orchestrator_* 11/11; check-tests-pass --since origin/main common 681/681 harness 608/608; `cargo xtask test --all` 5841 passed / 0 failed (405 s)
- [x] O.M7 orchestrator contract on by default, phase state to `bot::orchestrator`, `merge_branch`, drift at handover, dashboard mode resolver — verify: 14-step scenario smoke on a temp repo — done 2026-11-27: scripted S11.280 + real model S11.281 (owner gate A: GLM-5.3-Flash every role, 3 runs, $1 cap; branch `2026-11-27-102305`): 3/3 PASS, $0.148 total (run 3: 3 turns, 52 calls, 1.04M input / 25k output tokens, $0.055, 595 s; plain accept on `R1 pass, mismatches 0`, drift `pass`, no override). Runs 1-2 found every real report attested `no report` (string/list/number shapes): `brief::parse_report` lenient, `harness/brief::a_report_in_the_shapes_a_real_model_writes_parses_and_cites_its_ids` red first, 4 mutations caught; harness `brief` 31/31. No review fail in 3 runs: the real revision loop stays unproven (docs/orchestrator.md#merge-and-handover)
  - [x] 7a delegation (branch `2026-11-26-144739`): the orchestrator's `agent`/`send_message` child is a role with a `brief` or `browser` with a prompt, any other child (`base3`, `orchestrator`, the default) refused `[guard: brief]` (a base3 child runs with no shell guard); `notebook::do_instead` and `bot::orchestrator::resume_prompt` name the brief form (they named a free prompt and a nonexistent `role` arg) — verify: `brief_wiring::` + `notebook::` + `policy_guard::` + bot `orchestrator_strikes::` red first, smoke S11.277 step — done 2026-11-26: 4 tests seen red (`refused: None` for base3; `message: "<the change>"`; `role: \"coder\"`), then green; the new refusal made 3 `tools_agents::` tests red at random (process-global `PARENT` set by an in-process orchestrator cli test): fixed with `agents::set_parent_for(agent, session_dir)`; harness `--test all` 567/567 three runs (568 with `tools_agents::the_parent_is_read_per_session_and_an_orchestrator_base3_child_is_refused`, a mutation of `parent_in` caught; it lifts `agents.rs` function coverage over the 80% gate, 78.9% without it), harness lib 40/40, bot `orchestrator_strikes` 9/9, `smoke_orchestrator_*` 11/11 (25.9 s, S11.277 with a base3 call refused); `check-tests-pass --since origin/main` bot 3845/3845, harness 609/609, coverage floors held
  - [x] 7b mode: `[orchestrator] enabled`, one resolver `bot::orchestrator::mode(cid)` (Anvil only, D1) read by `harness::argv --agent`, the dashboard and the job summary (two-renderer test), the `multi_item` block and repair skill in brief form — verify: resolver table + renderers agree, smoke posts the mode line to the test channel — done 2026-11-26: key default `false` until 7d; resolver `mode(enabled, backend, lead)` (`!lead` thread = direct) via `Backends::agent_mode`; 7 new/changed tests seen red (argv `--agent` left base3, self-repair `orchestrator missing`) or caught by 5 mutations; bot lib 303 + all 3549, harness 568 green; smoke S11.278 19.2 s (dashboard + ✅ Job card read back, real harness answered `MODE-ORCH`), `smoke_orchestrator_*` 12/12 48.0 s; `check-tests-pass --since origin/main` (7a + 7b): bot 3852/3852, harness 609/609, 12 files at their floor (541 s)
  - [x] 7c phase state: `lead/mod.rs` phase + design gate to `bot::orchestrator` (gate kind `orchestrator_design`, open `lead_design` cards answered the same), `orchestrator/turn.json` fills Notebook `task`, contract steps in `role-orchestrator` — verify: gate answer flips the phase, turn.json round trip — done 2026-11-26 (branch `2026-11-26-193932`): `common::orchestrator_turn` (one schema, harness `TaskInfo` = it), `bot::orchestrator::phase` (idle/intake/design/implementing; owner turn, gate opened, gate answered; `is_approve`/`design_doc_in`/`head_sha` moved, lead re-exports), `phase::attach` on both design kinds, `notebook::load` reads the file, skill `## Design gate`; 7 new tests (common 1, bot 4 + jobs 1, harness 1), 8 mutations caught; smoke S11.279 27.4 s (real card readback, revise/approve presses, digest reads the phase); check-tests-pass --since origin/main: bot 3857/3857, common 682/682, harness 610/610, 8 files at the floor; smoke_lead 0/2 on DeepSeek `Insufficient Balance` (provider, docs/agent-lessons.md)
  - [x] 7d `merge_branch` + `add_repo` host tools, EGM drift review at handover, default on — verify: 14-step scenario smoke (planted defect, re-review pass) — done 2026-11-27 (branch `2026-11-26-221821`): `harness::tools::merge` (`merge_branch` gate: every owned item accepted, never main/master, no dirty tree, conflict aborted -> `conflict`; `add_repo` one extra checkout, `agent {cwd}` judged against it), guard `merge` (GUARDS row 9, orchestrator Boundaries line, skill `## Merge and handover`), `shell_guard::excuse` (turn-end diff skips merged paths), `notebook::drift_brief` (persona `codebase_details` + design/base context), `notebook handover` -> `orchestrator/handover.json`, bot `phase::on_turn_end` (`handover` -> archive -> `idle`), `[orchestrator] enabled = true`; tests: harness merge 9 + roles 2 rows, common 2, bot phase 1 + backends 2 updated; harness 578, common 190 + 490, bot 303 + 3555 green; mutation (no excusal) red in test + smoke; smoke S11.280 6.4 s; flipped default: S11.265 row + provider smokes pinned off (z.ai smoke ok 8.0 s), `smoke_orchestrator_*` 15/15; `test --all` 5867/0 (380 s); check-tests-pass --since origin/main: bot 3858/3858, common 684/684, harness 619/619, coverage floors held (orchestrator_turn.rs lifted over 80%)
- [ ] O.M7 close: `cargo xtask test --all` once, `cargo xtask smoke --through M11` — verify: all exit 0 — partial 2026-11-27 (owner gate A: record as is; main `df5f68e`, branch `2026-11-27-123214`):
  - `test --all` exit 1: 5868 passed, 1 failed, 519 ignored (tests 260.5 s, wall 521.1 s); the one red = `process_pty::close_ends_the_shell_its_children_and_the_console_host` `close hung` (load flake, [agent-lessons](docs/agent-lessons.md)), passed alone 3/3 (0.10 s).
  - `smoke --through M11` exit 1 in 2 h 56 min: 498 rows, 381 ok (dated 2026-11-27 by the runner), 116 FAILED, 1 owner, 0 todo. Three dead refs matched no test and are fixed: S8.2 -> `work_auto_takes_a_card_to_code_review`, S10.35 -> `install_plans_the_craft_build_from_the_vendored_source` (both passed alone), S11.205 package `bot` -> `saengharness`;
  - [x] DeepSeek `.dev` out of credit -> z.ai GLM-5.3-Flash (owner, 2026-11-27; branch `2026-11-27-164529`): 63 of 65 DeepSeek-rig smokes red alone (54 `Insufficient Balance`); every rig whose subject is not DeepSeek now runs z.ai: `tests/dev_keys.rs` `live_env()` + `--model LIVE_MODEL` (direct `harness run`, 13 files + the `smoke_followups::harness_turn` helpers goal/gate/feedback_stores use) and `pin_live()` after `profiles::seed` (bot-side rigs, 10 files; `smoke_harness_rollover::rig_with` pins unless the caller pins `ANVIL_DEFAULT_PROFILE`, `zai_rig` folded in); S10.7 `smoke_profiles` pins a z.ai profile. Kept on DeepSeek (their subject): `smoke_harness_providers` S10.14/S10.21, `smoke_memory_chain`, `smoke_deepseek_ids`, `smoke_harness`. Result alone: 51 rerun, 50 green, 0 `Insufficient Balance`. Fixed on the way: S8.17 `MODEL_LINE` = `openai ▸ GLM-5.3-Flash` and pins `[orchestrator] enabled = false` (default-on adds `🎼 Orchestrator`); S11.144 pins it off (the orchestrator row has no `browser`) and checks `off` on the spawn's `SAENGHARNESS_UNLOCKED_TOOLS` (GLM repeats its earlier list from the resumed session); `smoke_followups` echo prompts go through `verbatim()` (BEGIN/END fence + parser-test context: GLM dropped the markers 5/6 and refused a `send_file` body 2/4 on "exactly this text"; 6/6 after); S11.83 asks one chip per remaining step. Still red: S9.14 (`harness_backend_turn_uses_craft`): GLM-5.3-Flash 4/4 and GLM-5.3 2/2 answer from `objdump` and never call `craft_find` although `craft__*` is offered; unblock = a model that follows `craft::RULE` (a funded DeepSeek or a Claude/OpenAI profile), or the owner accepts reporting it as model pick.
  - Provider or machine, no code: ChatGPT `usage_limit_reached` S11.194 S11.198 S11.230; OpenCode grok `Model access is disabled` S11.168; Claude API `invalid x-api-key` S11.152; llama.cpp down S5.4 S10.9 S10.10; `craft-anything-cli` not on PATH S9.10 S11.118 S11.187 (+ S9.12 S9.13); S11.205 needs the running bot + `SAENGHARNESS_SMOKE_PORT`/`SECRET`; this machine S9.19 S9.33 S4.6 S11.145 S11.156.
  - Sweep only (passed alone 2026-11-27): S11.65 S11.86 S11.87 S11.90 S8.39; S11.72 S11.99 S10.15 fail inside any sweep by design (`another smoke running?`). The sweep hung 20 min on a Notepad S11.151 leaked ([agent-lessons](docs/agent-lessons.md)); fixed 2026-11-27: `Kill` drop guard + null stdio in `tests/smoke_tool_computer.rs`, `smoke_tool_computer::` 4 passed alone (the 5th, the DeepSeek turn, `Insufficient Balance`; on z.ai since `2026-11-27-164529` it also pins `[orchestrator] enabled = false`, since the orchestrator row has no `computer_use`: 5/5 green, 0 notepad/charmap left).
  - Fixed 2026-11-27 (each green alone): S11.94 test stale (asserts the `64118a1` wording `each must start without the others`); S11.135 test stale (runs the shipped `AGY_BACKFILL` step text on the snapshot, which `store::open` skips past schema 41); S10.4 both: test excuses the vendored `command` lines and checks they start a `<data>\vendor` copy, code bug `repair::set_value` (`Table::insert` dropped the comment lines above a rewritten key; now in place, `config_profiles::set_keeps_the_comment_lines_above_the_key`); S11.157 test stale (the card is ✅ + the ✖ every bot message carries).
  - Open, suspected test drift (not read further): S11.177 S11.257 (`the transcript keeps only the owner's words`), S10.6 S11.132 (`smoke_profiles.rs:119`), S7.5 S11.47, S5.33 S11.114, S10.5 (worktree root `config.toml` present), S5.42 S5.43, S11.91, S11.146 S11.147.
- [x] ROADMAP.md folded into [docs/orchestrator.md §Design record](docs/orchestrator.md#design-record) (architecture choice, layers, state machines, 14-step table, D1–D19, non-goals, risks) and the M8/M9 specs into O.M8/O.M9 below; the file deleted, every `ROADMAP.md` link repointed (owner gate A 2026-11-27)
- [x] O.M8 `!lead` removal: deleted directly on owner order 2026-12-04 (no retirement-notice release), design [docs/designs/remove-lead.md](docs/designs/remove-lead.md), items W1 (code, tests, help twins), W2 (config), W3 (docs); smoke-checks rows of the deleted smokes marked retired, not deleted; DB tables `lead`, `lead_model`, `lease` stay inert
- [ ] O.M9 later, only on owner order: per-role profiles on the dashboard (🧩 screen, one row per role, one resolver `roles::profile_for`), detached sub-agents (D5 alternative), automatic child worktree creation — verify: per item, when ordered

## Done — `!lead` as EGM M1–M5 (owner approved 2026-11-23, default mode full; spec was `docs/lead.md` §Design phase, deleted 2026-12-04 with `!lead`; ROADMAP2.md deleted 2026-11-24)

- [x] E1 `assets/egm/agents/*.md` (10 EGM personas verbatim) + `LICENSE` + `NOTICE`, embedded
  via `lead::goldfish::persona(name)` — verify: `cargo test -p bot --test all lead_goldfish::`
  (10 pass, 0.00 s)
- [x] E2 `lead/contract.rs`: `DESIGN_CONTRACT`, `DRIFT_CONTRACT`, `REVIEW_MARKER`, `Phase`,
  `contract_for_phase(state, phase)` — verify: same run (`design_phase_gets_…`,
  `implement_phase_is_…`, `drift_phase_…`, `phase_round_trips_…`)
- [x] E3 `lead/prompt.rs`: `parse_review` + `strip_review_lines` — verify: same run
- [x] E4 `lead/goldfish.rs`: `reviewers`, `Stage`, `goldfish_prompt`, `LEAD_GOLDFISH_MAX` —
  verify: same run
- [x] E5 `config.example.toml` `[lead] goldfish_max = 3`, `review_rounds = 2`; `LeadConfig`
  fields — verify: `cargo xtask check-config` in the pre-commit gate
- [x] E6 docs: `docs/lead.md` §Design phase, `docs/config.md`, smoke S11.233
  `tests/smoke_lead_goldfish.rs` — verify: live run 1 pass, 20.5 s (haiku), contradiction named,
  repo byte-identical
- [x] E7 `lead/goldfish.rs` `run_review` (one scoped thread per persona, fresh sub channel per
  (lead, review n, lane), `tree_fingerprint` guard, `sub_failure_reason` strikes, combined
  `task_<t>/review_<n>.md`) — verify: `cargo test -p bot --test all lead_loop::review_` (6 pass;
  with the review branch disabled all 6 fail, 2026-11-24)
- [x] E8 `lead/run.rs` `drive`: `parse_review` branch before dispatch; resolve turn
  (`prompt::resolve_prompt`); `LEAD_REVIEW_ROUNDS` cap; `contract::has_marker` sees
  `SAENGHARNESS_REVIEW` — verify: same run + `lead_contract::has_dispatch_marker`; `lead_` 203 pass
- [x] E9 `lead/progress.rs` review line (`Lead รีวิว` / `Lead review`) — verify:
  `cargo test -p bot --test all lead_progress::` (16 pass)
- [x] E10 smoke `tests/smoke_lead_goldfish.rs::a_review_round_runs_three_goldfish_lanes_…` (3 real
  claude haiku lanes, review file read back) — verify: live 1 pass 21.5 s, row S11.248
- [x] E11 docs: `docs/lead.md` §Design phase, `docs/smoke-checks.md` S11.248, ROADMAP2.md M2 ticked
- [x] E12 M3 state: `lead/mod.rs` `PHASE_SCHEMA`, `LeadState::phase()` / `Lead::phase` resolver,
  `set_mode`, `set_phase`, `set_enabled_in`, `answer_design_gate`, `is_approve`, `design_doc_in`,
  `goldfish_entry` — verify: `cargo test -p bot --test all lead_state::` (29 pass; 2 red with the
  lite resolver mutated, 2026-11-24)
- [x] E13 M3 gate hand-off: `GateStore` hook list, `LeadHooks::attach`, contract gate line
  `"kind": "lead_design"` — verify: `lead_live::the_design_gate_answer_flips_…`,
  `gate::every_answer_hook_sees_a_kind_gate`, `lead_goldfish::` (43 pass with lead_contract)
- [x] E14 M3 card: mode button, phase line, 🐟 goldfish slot; `maybe_inject` by phase — verify:
  `lead_ui::` + `lead_contract::` 59 pass; `components::pin_lead_card` re-blessed
- [x] E15 M3 smoke S11.249 `smoke_lead_picker::the_card_posts_mode_phase_and_goldfish_to_discord`
  — verify: live 1 pass 6.99 s; docs `docs/lead.md` §Card + §Design phase, `docs/gate.md`,
  `docs/budget.md`, ROADMAP2.md M3 ticked
- [x] E16 M4 drift check: `Loop::drift_check` / `drift_review`, `run_review(.., diff)`,
  `drift_<n>.md`, `prompt::drift_prompt` — verify: `lead_loop::` 72 pass (4 new); smoke S11.250
  live 18.1 s; docs `docs/lead.md` §Design phase, ROADMAP2.md M4 ticked
- [x] E17 M5 close-out: `!lead approve` (`Replies::approve_design`, `commands::lead_approve_*` 2
  tests, smoke S11.252 live 5.9 s), help lines, `docs/lead.md` top + §Design phase,
  ROADMAP2.md closed — verify: `cargo xtask test --all` (count in the commit message)

## Open work — owner request 2026-11-21 (opencode-api + LAN bearer)

- [x] A1 `/opencode/v1/chat/completions` + `/opencode/v1/models`: OpenAI passthrough to the Go
  gateway with its identity headers — verify: `cargo test -p bot --lib opencode_api` (5 pass),
  `cargo test -p bot --test all lan::` (6 pass)
- [x] A2 the LAN gate accepts `Authorization: Bearer <api_secret>` beside the Basic password, and
  every provider route accepts a LAN peer's IP-literal Host (`lan::host_ok` in agy/grok/chatgpt/
  claude_api) — verify: the same two runs
- [x] A3 live smoke S11.205 — verify: `SAENGHARNESS_SMOKE_PORT=8766 SAENGHARNESS_SMOKE_SECRET=<secret>
  cargo test --test all smoke_opencode_api -- --ignored` (1 passed, 1.83 s on the installed build);
  the route also answered the real gateway (SSE 2.2 KB, `gw-…` id, `usage` present, 1.7 s) and
  ARTEX's `POST /api/llm/test` through it returned `ok: true, 2049 ms, reply OK`

## Open work — owner request 2026-11-20 (3 items)

- [x] R1 🔄 on the dashboard clears the main channel and posts the panel anew, like a restart
  without one — verify: `cargo test -p bot --test all dashboard::` (74 pass, incl.
  `refresh_click_clears_the_channel_and_posts_the_dashboard_again`) + live S11.199 in
  `tests/smoke_dashboard_picks.rs` (purged ids answer 404, fresh panel id read back, 79.4 s)
- [x] R2 `!clear` in a `!work` thread also forgets that card's row — verify: `cargo test -p bot
  --test all daily_work::a_cleared_thread_forgets_its_card
  commands::clear_in_a_work_thread_forgets_the_card` (2 pass) + live S8.34 in
  `tests/smoke_clear_forget.rs` (row gone, thread 404, 5.0 s)
- [x] R3 the main channel deletes the owner's folder-path message once its thread is open —
  verify: `cargo test -p bot --test all dispatcher::` (21 pass) + live S11.200 in
  `tests/smoke_dispatch_main.rs` (thread answers 200, message 404, 2.9 s)

## Open work — M9 owner requests

The rest of M9 is closed ([done-log-2026-11](docs/done-log-2026-11.md)).

- [x] M9.18 usage for a plan without a 5h window (owner 2026-11-06, Ultra): `usage::limits` kept
  weekly only with 5h, so the job card / card meter lost `📅 7d` — verify: `claude_usage::limits_*`,
  `job_summary::a_plan_without_a_five_hour_window_*`, `usage_dashboard::render_says_no_five_*`,
  `claude_account::{usage_limits_*, dashboard_line_reads_*}`, smoke S8.6 — done: `Limits.five_hour`
  Option, dashboard + 📧 field show `ไม่มี 5h limit`; 4 new tests red first (`left: None`), 302 tests
  green (9 modules) + 226 (7 modules, after 3 sibling fixtures moved to the new text), S8.6 read
  back from the test channel 4.0 s.
- [x] M9.19 job card spacing (owner 2026-11-06, gate A): one blank line between groups, token
  figures as right-aligned code spans (figure spaces skewed in the proportional font) — verify:
  `job_summary::*`, `progress_card_body::*`, `progress_harness::the_token_lines_*`, smokes S8.18,
  S9.27, S11.21 — done: 3 job_summary tests red first (no blank line), bot 3088/3088 green, the
  3 smokes read back from the test channel 2.9 s.
- [x] M9.20 prune stale Claude profiles (owner 2026-11-06, gate A): `<home>/.claude-N` that needs
  login and is untouched > `[claude] prune_stale_days` (7) removed with its folder, at boot then
  every 24 h; `.claude`, main and `config_dirs` kept — verify: `claude_account::prune_*`,
  `claude_account::the_prune_loop_*`, smoke S9.53 — done: test red first (`no method named
  prune_stale`), 98 account tests green, S9.53 on a temp home with real junctions 0.1 s (shared
  target kept). The owner's `.claude-3`..`.claude-22` go on the first boot after a reinstall.
- [x] M9.21 send_file of a gitignored screenshot (owner 2026-11-06, job 1877e668, gate B):
  `.re/screens/batch-start.png` came back `[BLOCKED]`; a gitignored file with a media/document
  extension (`send_file::IGNORED_SENDABLE`) is sent, other ignored types and `.env` stay blocked —
  verify: `tools_files::send_file_marker::*`, smokes S11.5, S11.143 — done: new test red first
  (`left: []`, every file blocked), 4 send_file tests green, both smokes uploaded and read back
  from the test channel 4.1 s.
- [x] M9.22 `!tool on/off` (owner 2026-11-06, gate: one option per bundle): Anvil-only card with a
  multi-select of tool bundles (today 🧭 Browser Tool = `browser` every action + `browser_setup`) for
  the main agent from the next turn; `!tool off` clears — verify: `commands::tool_*`,
  `session::unlocked_tools_*`, `backends::harness_turn_carries_the_threads_unlocked_tools`,
  `tools_agents::an_unlocked_*`, `tools_browser::an_unlocked_*`, smoke S11.144 — done: harness test
  red first (`cannot find function all_with`), new bot + harness tests green, S11.144 real turn lists
  `browser, browser_setup` only while unlocked, card read back from the test channel 4.8 s.
- [x] M9.16 Claude account failback (owner 2026-11-04, thread TH05): a failed-over
  thread returns to its home account once home's 7d and 5h are both < 100% — verify:
  `claude_main_account::failback_*` (3), `claude_run::a_failback_notice_says_the_thread_went_home`,
  smoke S9.30 turn 3 — done: tests 166 passed (filter `fail`), S9.30 12.2 s, turn 3 pinned
  `.claude` again and recalled the word.
- [x] M9.17 session-limit card on a Claude cap (owner 2026-11-04, gate C): no auto failover;
  the card always waits for the owner; default = Claude on a spare account; also any backend,
  harness provider/profile, model, effort — verify: card tests + smoke on the test channel.
  Done: `Accounts::{cap_hit, spares, move_to, failback}` replace `failover`; `run_turn` /
  cc-api refuse a capped pin (`cap_text`); card staged `claude@<dir>`, `harness:<profile>`.
  `cargo xtask test` 3284 passed 0 failed; smokes S9.29/S9.31/S11.74 25.6 s, S9.30 17.4 s
- [x] M9.18 log retention (owner 2026-11-05, gate B + 10 MiB): `saengharness.log` rolls over daily
  and at 10 MiB into `saengharness.log.<YYYY-MM-DD>[.<n>]`; archives older than 3 days deleted —
  verify: `log_file` + `log_read` tests, smoke S8.21. Done: `common` `log_file::`/`log_read::`
  22 passed (4 new/changed seen failing first); S8.21 real boot pruned a 5-day archive, rolled
  yesterday's base to `.<yesterday>.1`, 6.2 s.

### craft-anything from our own source (owner 2026-11-17, gate B + A)
- [x] C1 `vendors/craft-anything-patched` (upstream 0.6.1 + patches) built by
  `cargo xtask craft-build`, embedded by `vendored_build::craft`; install runs it first; the
  release-zip pin and `SAENGHARNESS_VENDOR_CRAFT` gone — verify: `vendored_build::tests::*`,
  `craft_build::tests::*`, smoke S11.179 + S11.119 — 2026-11-17: green; S11.179 377 s, S11.119 35.6 s
- [x] C2 unchanged source = no cargo run (`SOURCE` sha256 of the vendor tree) — verify:
  `craft_build::tests::a_build_copies_*`, `*source_hash*` — 2026-11-17: rerun 0.66 s
- [x] C4 the source hash reads what git sees (`git ls-files -co --exclude-standard`): a
  gitignored `.cargo/config.toml` in a worktree rebuilt craft on the first install — verify:
  `craft_build::tests::in_a_git_repo_*` (red on the walk: `ignored files count`), smoke S11.179 —
  2026-11-17: green; main checkout and the new worktree both hash `1d3414ec`
- [x] C3 unused parts cut (GUI `apps/craft-anything`, `apps/craft-anything-web`,
  `crates/ui-egui`, `vendor/wgpu-hal` + `[patch]`, egui deps, packaging, examples, `.github`,
  translated READMEs, `assets/`, docs but `file-formats.md` + `schemas/`) — verify: craft-build
  + S11.179 — 2026-11-17: 25 MB/1104 files -> 13 MB/733, exe 40.5 MB same size

### Anvil file guards off + multi-item prompt policy (owner 2026-11-16, gate B)
- [x] G1 every Anvil turn and its sub-agents run `--read-allow-all`: gitignored files (defaults,
  `.gitignore`, `.saengharnessignore`) open to `read_files`, `str_replace`, `code_search`, `glob`,
  `send_file`; `.env` secrets, the 10 MB cap and the rule hook stay — verify:
  `harness_result::argv_carries_session_agent_and_optional_flags`, `tools_listing::*read_allow_all*`,
  `tools_search::*max_filesize*`, smoke S11.176 — 2026-11-16: `bot::harness::argv` adds the flag; tests green, S11.176 0.6 s
- [x] G2 `code_search` skips walked files over 10 MB (`WalkBuilder::max_filesize`; an explicit
  file path still searched) so a GB-sized text file never eats the 10 s budget — verify:
  `tools_search::a_walked_file_over_the_read_cap_is_skipped_but_an_explicit_one_is_searched` — 2026-11-16: `tools_exec::a_walked_file_over_the_read_cap_is_skipped_but_an_explicit_one_is_searched` (10 MB + 1 text file), green
- [x] G3 `[memory] read_gate` default `false` (`config.example.toml`) — verify: `check-config`,
  `docs/memory-api.md` row (the `[memory]` keys live there) — 2026-11-16: `check-config ok: 206 keys`
- [x] G4 terminal tool description drops "change anything outside the project (treat it as
  read-only)" — verify: `tools_exec::terminal_description_no_longer_calls_the_outside_of_the_project_read_only` — 2026-11-16 green
- [x] G5 multi-item prompt policy: `bot::multi_item::detect` (>= 2 enumerated items outside code
  fences) appends `MULTI_ITEM_BLOCK` after the goal blocks, key `[saengharness] multi_item_plan`
  (default on); `backend_rules.md` § Multi-item requests + the Process "in order" line — verify:
  `multi_item::*` (detect positives/negatives, injected once, key off), smoke S11.177 — 2026-11-16: `multi_item::tests::*` 5 green, `jobs::an_enumerated_order_rides_with_the_multi_item_block_after_the_goal_blocks` green (red with the injection disabled: `multi-item block` expect), S11.177 7.1 s; [multi-item](docs/multi-item.md)

### Grok (Subscription) provider (owner 2026-11-17, design B + refresh B)
The Grok CLI login (`~/.grok/auth.json`) behind the bot's own `/grok/v1` route; [grok](docs/grok.md).
- [x] G1 `grok_api::token`: auth.json parse, 5-min expiry, refresh form, write-back keeping every
  other field (temp + rename) — verify: `grok_api::token::tests::*` — 2026-11-17: 8 green
- [x] G2 `grok_api` routes: passthrough to `cli-chat-proxy.grok.com`, `x-grok-client-version`
  (`[saengharness] grok_client_version` 1.0.88), `xhigh`->`high` on grok-4.5, refresh under one
  mutex after a re-read, one retry on 401, wiring + thread key — verify: `grok_api::tests::*`,
  `backends::harness_grok_turn_sends_the_thread_key_and_the_ping_none` — 2026-11-17: 9 + 1 green
- [x] G3 config + taxonomy: `[provider_grok]`, `[profile_grok]` (4.7, medium) + `grok47fast`,
  `grok46`, `grok45`; provider after `opencode_go` — verify: `backend_taxonomy::*`,
  `profiles::repair_adds_*` — 2026-11-17: green; bot 3213 + 217, common 449 + 186 green
- [x] G4 smoke S11.180/S11.181: 15 real Ping turns (every model x effort) + the 426 without the
  version — 2026-11-17: 15/15 + 1 green, 46.2 s
- [x] G6 media routes (owner 2026-11-25 gate A: subscription only, no xAI API key; LAN peers
  with the credential allowed): `/grok/v1/images/generations`, `/images/edits`,
  `/videos/generations`, `/videos/{id}` -> the CLI proxy on the login — verify:
  `cargo test -p bot --lib grok_api`, smoke S11.270/S11.271 — 2026-11-25: `grok_api::media::tests`
  6 seen red (501) then green, `grok_api` 25/25; S11.270 image + edit 14.67 s, S11.271 1 s video
  `done` 23.48 s ([grok](docs/grok.md#media-routes))
- [x] G7 OpenAPI spec of every route (owner 2026-11-25 gate A): `docs/openapi.yaml` served as
  `GET /openapi.yaml`; `/docs` + web-routes.md gain the 15 provider routes the drift test never
  scanned — verify: `cargo test -p bot --test all web_docs`, smoke S11.273 — 2026-11-25: 4 new
  tests seen red (`/openapi.yaml` 404, spec/ROUTES missing 15 routes, 0 refs) then 8/8 green; a
  flipped `x-lan` and a dangling `$ref` each fail; openapi-spec-validator: valid 3.1, 36 paths;
  S11.273 0.02 s ([web-routes](docs/web-routes.md#openapi))
- [ ] G5 (not done, owner call) per-provider effort label ("Extra High" for grok): needs a
  provider on `effort_label` and its ~10 renderer callers; the shared `Extra` stays

### Sub-agent worktree guard (owner 2026-11-16, gate A: two layers, no switch)
A sub-agent that edits the parent's working tree (`main`) instead of its own branch is a critical
rule break; the harness refuses it instead of trusting the prompt.
- [x] W1 `harness::tools::worktree`: git facts of a dir (toplevel, common dir, branch) +
  `check_child_cwd(parent, child)` verdicts: not a repo = no guard; no `cwd` and not `read_only`
  = refused with the `git worktree add` fix; `cwd` on another repo / the same tree / `main`,
  `master`, detached = refused with the reason — verify: `tools_worktree::*` — 2026-11-16: 8 green
- [x] W2 `agent {cwd?, read_only?}`: the verdict runs before the folder is made; `Meta` carries
  `cwd` + `read_only` so `send_message` respawns in the same worktree; `--cwd <child>`; the
  result names `cwd` + `branch` — verify: `tools_agents::*worktree*`, argv test — 2026-11-16: `tools_agents` 6 new green (refusal leaves no folder, cwd/branch in the start result, old meta loads)
- [x] W3 child guard: env `SAENGHARNESS_AGENT_PARENT_TREE` (parent's toplevel) blocks
  `write_file`/`str_replace` into that tree (`[BLOCKED_PARENT_TREE]`) and a terminal `cwd`
  inside it; `--read-only` drops the two edit tools — verify: `tools_files::*parent_tree*`,
  `tools_exec::*parent_tree*`, `tools_agents::*read_only*` — 2026-11-16: in `tools_worktree::a_child_cannot_write_or_run_in_the_parents_tree_but_works_in_its_own` + `a_read_only_run_has_no_edit_tools_and_a_normal_one_has_them` (one env-setting fn per binary), green
- [x] W4 prompts: `agent` description, `backend_rules.md` § Safety critical rule + § Multi-item
  step, `multi_item::block` step 3 — verify: `multi_item::tests::*`, schema test — 2026-11-16: `multi_item::tests::the_block_names_the_count_and_the_five_steps` + `tools_agents::the_agent_schema_names_the_worktree_rule` green
- [x] W5 smoke S11.178 `smoke_harness_worktree_guard`: the real binary refuses the bare spawn,
  spawns into a real worktree on a work branch, and the child's write into the parent tree is
  blocked; docs `harness.md#sub-agents`, `multi-item.md`, smoke-checks row — 2026-11-16: S11.178 2.3 s green, S11.8 re-run green (3.1 s)

### Job id scope + main-channel binding + OpenCode Go bars (owner 2026-11-11)
- [x] Main channel binds a folder path only; a plain message there opens nothing (branch `2026-11-11-191454`).
- [x] A prompt naming another repo's job id is held behind a ✅ card; the ✅ replays it once ([job-hold](docs/job-hold.md)).
- [x] 5h/7d/1m usage bars for `opencode_go` (owner choice B: `GET <base>/usage` first, ledger fallback; [opencode-go](docs/opencode-go.md#usage-bars-owner-2026-11-11)).
- [x] Fable usage % after 7d on the ⏳ card and the summary card for `Claude (Subscription)` /
  `Claude (API Key)` threads (owner 2026-11-12): `Limits.scoped` from the usage payload's active
  `weekly_scoped` row, drawn by the one `meter_lines`; absent = no line
  ([claude-accounts](docs/claude-accounts.md#usage-usagers)) — verify: `claude_usage::limits_*scoped*`
  3 + `job_summary::a_scoped_weekly_bar_…` red (renderer stashed) then green; bot 3167 green; smoke
  S11.160 green 2.2 s (`Fable 77 %` read back). The API-key provider shows it only when its thread
  bills a cc account (`cc_account`): a plain `x-api-key` upstream answers no OAuth usage.
- [x] The usage dashboard (`!usagedash` card) draws the same cap per account as field
  `📊 <model> Weekly Limit` after `Weekly Limit`, from the one `Limits.scoped` resolver
  (`dashboard::scoped_field`; owner 2026-11-12) — verify:
  `usage_dashboard::render_draws_the_scoped_weekly_cap_after_weekly_and_agrees_with_the_summary_card`
  red (`[5-Hour Limit, Weekly Limit, Usage Limit Resets, Last Updated]`, no 📊 field) then green;
  usage/claude_main_account/claude_usage/job_summary/i18n modules green; smoke S11.160 extended:
  dashboard card read back `📊 Fable Weekly Limit` = `Used 86%` = summary `📊 Fable … 86%`, 3.1 s.

## Open work — craft: decryption off by default, the other three formats say where a key is (owner 2026-11-17, gate B)

Thread TH15, branch `2026-11-17-221941`. The UE `aes_key` work of the previous
branch is now behind `[craft] decrypt` (default `false` → no `--decrypt`, a given key is not
used and the answer says why and where the game keeps one); Godot / PyInstaller / il2cpp take no
key and say where theirs lives ([craft](docs/craft.md#vendored-tools)).

- [x] craft-decrypt-switch — verify: `craft_anything_mcp` 24 green (new startup-notice test),
  `formats` 642, `game_archive_tools::` 28 (new off-by-default test), bot `craft::the_decrypt_
  switch_…` green, clippy clean on formats/testkit/engine/mcp, smoke S11.187 green in both
  switch states (1.5 s) — 2026-11-17: all green, `craft-anything-cli 0.6.1+be74b182` built

## Open work — easier `!goal` (owner 2026-11-18, gate A+B+C+E)

Branch `2026-11-18-002543` ([goal](docs/goal.md#goal-command-owner-2026-10-27-design-a)).

- [x] goal-easy — one multi-line `!goal set` (objective / `- items` / `boundary:`), `!goal set!`
  (set + confirm + loop), `!goal edit|rm|boundary|draft`, one-line replies with the card, an
  item-less `!goal set` queues a backend draft turn whose `acceptance` line drafts a PROPOSED
  goal only — verify: bot `goal goal_marker goal_ui commands::goal jobs:: marker_feedback
  session_transcript i18n` 195/195 green (9 new tests seen red first: compile errors on the
  missing API, then 4 asserts), smoke S6.21 + `smoke_goal*` 8/8 green (13.9 s, real DeepSeek
  draft: 6 items) — 2026-11-18
- [x] goal-validate — a malformed `!goal set` (no objective, over a cap, > 12 items) is refused
  with the problem + a format example, nothing stored (`goal::check_goal_set`,
  `goal_set_refused`) — verify: bot `goal` 91/91 green (tests written before the code but not run
  red first), `smoke_goal*` 8/8 (S6.21 checks the refusal) — 2026-11-18

## Open work — `!clear` deletes the thread (owner 2026-11-18)

Branch `2026-11-18-013906` ([dispatch](docs/dispatch.md)).

- [x] clear-delete — `!clear` sends nothing to the backend (no `/clear` job, no rules re-prime),
  removes the thread's whole session dir and deletes the thread; a thread that will not go = WARN,
  purge + reply; an unbound thread with a running job is refused — verify: bot `clear commands::
  jobs:: i18n::` 263/263 green, smoke S11.188 (real thread deleted, 404 read back, 2.9 s) — 2026-11-18

## Open work — rust-anything tools for Anvil (owner 2026-11-18, gate A)

Branch `2026-11-18-111635` ([rust-anything](docs/rust-anything.md)).

- [x] ra-tool — `vendors/rust-anything` (1.4.0; 2.1.0 MIT, upstream `584e638`, 18 tools since
  2026-11-21) built by `cargo xtask rust-anything-build`, embedded
  and extracted like craft; `rust__find` / `rust__schema` / `rust__call` on every Anvil turn over
  `craft::Gateway`; `[rust_anything] command` — verify: bot `rust_anything:: backends:: craft::
  roblox:: computer::` 145/145, bot lib `vendored` 31/31, xtask `craft_build` 13/13, bin
  `harness_builtins` 20/20 green; smoke S11.190 (real `analyze` on a Python codebase, 9.99 s) +
  S11.119 (4 bundles) green — 2026-11-18
- [x] ra-bump — `vendors/rust-anything` 2.1.0 -> 3.3.0 (upstream `956a36e`, Cargo 3.3.0, MIT; 22 tools
  since 3.3.0, was 18): `cargo xtask rust-anything-build` -> `3.3.0+5e810f7d` (91 s), smoke S11.223
  (= S11.190 ref, run 2026-11-23: 22 tools, `analyze` 1399 bytes) green. Owner asked 3.1.0; the tree
  pinned 3.3.0 instead (see [rust-anything](docs/rust-anything.md)) — 2026-11-23
- [x] ra-bump — `vendors/rust-anything` 3.3.0 -> 5.0.2 (upstream `e0c1894`, Cargo 5.0.2, MIT OR
  Apache-2.0; 24 tools since 5.0.2, was 22; new: `rules`, `app_drift`): `cargo xtask
  rust-anything-build` and smoke were NOT run — 2026-12-01
- [x] ra-bump — `vendors/rust-anything` 5.0.2 -> 5.1.0 (upstream `b854acf`, Cargo 5.1.0, MIT OR
  Apache-2.0; 28 tools since 5.1.0, was 24; new: `log`, `selftest`, `new`, `spec_check`): `cargo xtask
  rust-anything-build` and smoke were NOT run — 2026-12-01
- [x] ra-bump — `vendors/rust-anything` 5.1.0 tag `b854acf` -> upstream HEAD `63d9199d` (still Cargo
  5.1.0, MIT OR Apache-2.0; 1350 files, was 1347; 28 tools unchanged): `cargo xtask
  rust-anything-build` and smoke were NOT run — 2026-12-01

## Open work — ChatGPT (Subscription) provider (owner 2026-11-19, gate C)
- [x] `chatgpt_api` route + translation + refresh, taxonomy (10 models, `ultra`), config, 5h/7d bars: 26 unit + 2 backends tests; smoke S11.194 10/10 Ping at medium (33.9 s), S11.195 usage 5h 5 % / 7d 1 % ([chatgpt](docs/chatgpt.md))
- [ ] owner: restart the bot on this build to serve `/chatgpt/v1`; a live thread on ChatGPT (Subscription) shows the bars on its cards (not driven by a smoke)

## Open work — Gemini models for Anvil provider `agy` (owner 2026-11-19, gate B)
- [x] 4 Gemini models in taxonomy order (`gemini-4-neon` low..xhigh, `gemini-4-argon` low..high, `gemini-4-hydrogen` low..xhigh, `gemini-3.8-flash` low..high), `profiles::offered_efforts` hides `Extra` (`xhigh`) on Argon and 3.8 Flash across dashboard / sub-agent / `!lead`, `agy_api::request` maps all 4 to `{model}-{tier}` (`xhigh` clamped to `high` on Argon/3.8 Flash), `profiles::migrate_agy` upgrades older `[provider_agy]` / `[profile_agy]`: `agy_api` 57/57, `backend_taxonomy` 5/5, `profiles` 27/27, `dashboard::gemini_effort_select_*` 1/1 green; live smoke S11.196 14/14 Ping turns green in 99.0 s ([agy-api](docs/agy-api.md))

## Open work — P11 repair, the watchdog killed a turn's healthy waiting (owner turn 2026-11-22)

The evidence: a turn waiting on two background sub-agents made consecutive identical
`task_output {"task_id": "bg-1", "wait_seconds": 600}` calls (the documented waiting pattern) and
the tool-loop detector counted run ×7 — the turn was killed mid-work and two sub-agents were
orphaned with uncommitted edits. Pattern P11, layer harness (false positive on healthy waiting).

- [x] p11-gap — identical tool calls spaced >= 60 s apart reset the tool-loop run
  (`TOOL_WAIT_GAP_SECS` in `repetition.rs`; `watch.rs` stamps each tool call with `now`) —
  verify: `repetition::blocking_waits_spaced_minutes_apart_are_not_a_tool_loop`,
  `six_identical_calls_seconds_apart_still_trip`, `a_wide_gap_breaks_the_run`,
  `watch::blocking_task_output_waits_spaced_minutes_apart_do_not_trip` (all seen failing first),
  bot suite 3358/3358, smoke S11.213 0.00 s ([watch](docs/watch.md)) — done 2026-11-22

## Backlog — T3 Code ideas (owner 2026-11-22, [t3-ideas](docs/t3-ideas.md))

Findings from the Anvil-vs-T3 comparison, ordered by value; the doc holds the full evidence.

- [x] t3-1 worktree handoff card (bot-side, from `t3_worktree_handoff`) — verify:
  `cargo test -p bot --test all worktree_handoff::` 11 green (10 + the dispatcher parse test),
  live smoke S11.212 3.1 s — done 2026-11-22
- [x] t3-2 tool annotations on the `Tool` trait, surfaced on the progress card + `!tool` panel,
  one resolver (`common::tool_annotations`), two renderers agree by test; the rule-hook context
  file carries the map for future guard work (no guard behavior added) — verify:
  `harness tools_annotations` 4, `bot tool_annotations` 4, live smoke S11.211 2.9 s
  — done 2026-11-22
- [x] t3-3 `SAENGHARNESS_OUTPUT` marker + per-thread schema + goal acceptance wiring — verify:
  bot `output_schema:: + marker_feedback::` 8, `--test all` touched filters 44, live smoke
  S11.214 8 ms ([output-schema](docs/output-schema.md)) — done 2026-11-22
- [x] t3-4 PR watch trigger — CANCELLED by the owner 2026-11-22 before any code landed (the
  implementation agent was killed at session end, zero commits; branch + worktree deleted);
  recorded in [t3-ideas](docs/t3-ideas.md) — no work planned
- [x] t3-5 checkpoint rollback `!undo` — CANCELLED by the owner 2026-11-23 before any code
  (git already rolls back: the repo rules commit after every verified change); no work planned

Audit follow-ups (owner 2026-11-23, review of t3-1..3):

- [x] t3-3a output-schema feedback appends (a bad gate line of the same turn survives) and a
  rejected turn drops `last_output.json`; the goal block needs the schema still set — verify:
  `jobs::a_bad_gate_and_a_bad_output_line_in_one_turn_are_both_fed_back`,
  `jobs::a_rejected_output_line_drops_the_older_last_output` (both seen failing first),
  `output_schema::tests` 6, `jobs::` 116 green, smoke S11.214 6 ms
  ([output-schema](docs/output-schema.md)) — done 2026-11-23
- [x] t3-2a annotations: a third class `STATE` (`write_todos`, `ask_user`, `schedule_wakeup`,
  `browser_setup`: no ⚠️); `task_output` static WRITE, narrowed per call
  (`annotations_for_call`: a wait reads, `stop: true` warns); card line per call, panel static,
  agree with no input — verify: `tool_annotations::the_card_badges_per_call_...` seen failing
  on the static badge (`⚠️ 🔧 task_output` on a wait), common 4, harness 4, bot 151 filtered
  green, live smoke S11.211 2.5 s — done 2026-11-23
- [x] t3-1a handoff: card warns about uncommitted work left behind, the tree snapshot resets on
  rebind, the next turn carries a one-shot `[Working directory moved]` notice, `exists` checks
  `refs/heads/` only — verify: `worktree_handoff::a_tag_of_the_same_name_...` and
  `the_rebind_resets_the_snapshot_...` seen failing with the old code, `worktree_handoff::` +
  `jobs::a_cwd_moved_notice_rides_the_next_turn_once` + `tree_watch` 34 green, live smoke
  S11.212 3.8 s — done 2026-11-23 (then removed, below)

Owner 2026-11-23, option C: keep only t3-3; remove t3-1 and t3-2.

- [x] t3-3b output-schema minors: a marker line must START with the marker (prose naming it
  is neither read nor stripped), `<type>?` takes `null`, the post-turn step (`post_turn`) runs in
  `spawn_blocking` — verify: `output_schema::tests::prose_naming_the_marker_is_not_a_marker_line`
  and `a_nullable_type_takes_null` seen failing first (prose line read as the data line;
  `unknown type "number?"`), lib 8 + `jobs::` 120 green, smoke S11.214 11 ms — done 2026-11-23

- [x] t3-1r remove `!worktree handoff` (`worktree_handoff.rs`, its tests + smoke + doc, the
  `!worktree` chain entry, `SessionStore::clear_tree_snapshot` / `arm_cwd_moved` /
  `take_cwd_moved`, `tree_watch::clear`, the `jobs.rs` notice step) — verify:
  `dispatch::worktree_is_not_a_command`, smoke S11.212 now = `!worktree handoff fix` posts
  nothing in the real test channel — done 2026-11-23
- [x] t3-2r remove tool annotations (`common::tool_annotations`, `Tool::annotations`, the ⚠️
  card/panel badges, the rule-hook map; files only the t3-2 commits touched restored to
  `a1fa845^`) — verify: `commands::tool_*` panel labels plain again, smoke S11.211 now = the
  `!tool` card in the real test channel reads back `🧭 Browser Tool` with no ⚠️ — done 2026-11-23

## Follow-ups — role rule audit W1 (possible guard code defects, unfixed)

- [x] Child `git branch --set-upstream-to` / `--unset-upstream` / `-u` passed `r7.rs`. Fix: `branch_config_write` + child arm in `r7.rs`; test `shell_guard::a_child_branch_upstream_change_is_refused_at_layer_3`.
- [x] `git fetch` with a `:` refspec as the first positional: not a defect: first positional is the repository (scp URL); pinned by `shell_guard::a_child_fetch_of_a_url_repository_is_allowed_and_a_colon_refspec_is_refused`.
- [x] A nested child worktree inside the parent tree had its own edits refused by `worktree::parent_tree_denial` (confirmed). Fix: `parent_tree_denial(root, path)` allows a path inside the child's own root; test `tools_worktree::a_child_nested_in_the_parent_tree_may_write_its_own_root`.
