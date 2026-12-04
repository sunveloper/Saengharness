# Done — 2026-11

Closed tasks moved verbatim from the old root `TODO.md` (task ids, verify commands, measured
numbers), covering the owner requests of 2026-10-24 .. 2026-11-12. Open items live in the root
[TODO.md](../TODO.md); older sections are in [done-log](done-log.md). Never edit an entry except to
correct a fact.
Plan source: [architecture](architecture.md).

## Vendored cache outside target (owner 2026-11-03)

- [x] C.1 `vendored_build::cache_dir` = `%LOCALAPPDATA%\Saengharness\vendored-cache\` (was
  `<target>\vendored-cache\`, deleted by the install's `saengharness-clean.cmd`) — verify: bot lib
  vendored tests 27/27 (cache_dir test seen failing first), smoke S11.119 green on the rebuilt exe
  — done 2026-11-03

## Installer prerequisites (owner 2026-11-03)

- [x] P.1 install.ps1 step 1 installs missing Git / Rust / VS Build Tools (C++) / Node with winget
  after one confirm (install / skip / cancel) — verify: smoke S10.31 on PS 5.1 + pwsh 7 (dry run:
  missing list, `would run: winget ...`, skip, cancel), S10.14 wizard still green — done
  2026-11-03. Unverified: real winget on a clean Windows

## Embedded craft tools (owner 2026-11-03)

- [x] E.1 embed both tools in the exe: `crates/bot/build.rs` -> `src/vendored_build.rs` downloads
  pinned craft-anything (release zip + sha256, `curl.exe`) and rea-agents (npm install + zip) into
  OUT_DIR; `src/vendored.rs` extracts stale bundles to `<data>\vendor\` at boot and points
  `[craft]` / `[rea] command` via `config::write` (only a version change writes); CLI
  `saengharness vendor extract [--data-dir <dir>] [--force]`; `cargo xtask vendor-tools` + the
  install-time vendor step retired — verify: bot lib vendored tests 22/22, xtask 186/186, live
  smoke S11.119 (real CLI) 11.75 s: extract 2 bundles, rerun 0, `--force` 2, both tools answer
  `--version` — done 2026-11-03, commit 754ad11
- [x] E.2 token step: install.ps1 asks the Discord token every run (step 4/9, hidden, Enter =
  keep what the config has) and it lands in any config source via `SAENGHARNESS_INSTALL_TOKEN` —
  verify: steps renumbered in docs/dev-scripts.md, saved-answers replay unchanged (token never
  saved), xtask install edits unchanged beyond the vendor drop — done 2026-11-03, wizard smoke
  green on PS 5.1 + pwsh (dry run), commit 754ad11
- [x] E.3 docs + config in the same change: docs/craft.md (`#vendored-tools`),
  docs/dev-scripts.md (vendor-tools section gone, install 9 steps), config.example.toml
  comments, smoke-checks row — done 2026-11-03, commit 754ad11

## Embedded tools review fixes (owner gate A 2026-11-03, review of 242fa3b)

- [x] R.1 pins only: `vendored_build` asks no API unless `SAENGHARNESS_VENDOR_LATEST=1` at build time
  (`cargo:rerun-if-env-changed`); downloads cached in `<target>\vendored-cache\` (craft sha-checked
  on hit); one `MAX_BYTES`; anchor `craft.md#vendored-tools` real; README vendor claim fixed;
  install.ps1 step comments 1-9 — verify: bot lib vendored tests 27/27 (4 new seen failing first:
  API asked in pinned mode, stale dep kept, `x-craft-anything-cli.exe` taken, lock error without
  cause) — done 2026-11-03
- [x] R.2 `vendored::extract` stages in `<dir>.new` and swaps (stale files gone, exact CLI name,
  `in use` error text) — verify: smoke S11.119 25.45 s: rerun 0, `--force` 2 drops a stale file,
  `--force` with `craft mcp` running lands 2 (Windows renames the running exe's dir) — done
  2026-11-03. Unverified live: the cache filling on a cold OUT_DIR (unit-tested only)

## Vendored craft tools (owner 2026-11-03)

- [x] V.1 `cargo xtask vendor-tools` (`xtask/src/vendor.rs`) + the `install` step: craft-anything
  (newest release, sha256-checked) and rea-agents (newest npm, `--ignore-scripts`) into
  `<dir>\vendor\`, `[craft]` / `[rea] command` written as absolute shlex-quoted commands —
  verify: xtask unit tests green, live smoke S11.119 (real download + both vendored tools run)
  — done 2026-11-03: xtask 198/198 (9 vendor + 3 install cases), smoke S11.119 real 20.1 s:
  craft-anything 0.3.0 (63 MB portable zip, digest from the release) + rea-agents 6.8.0
  (176 packages) into a path with a space, both print their versions, rerun downloaded nothing
- [x] V.2 docs + config in the same change: docs/craft.md (`#vendored-tools`), docs/dev-scripts.md
  (`#vendor-tools`, install `--no-tools`), README row, config.example.toml comments,
  docs/smoke-checks.md row — done 2026-11-03

## M9 diag and release

Plan: [architecture](architecture.md) `#dev-scripts-and-diag`, `#goal-checks`. Rows: smoke-checks `## M9`. Every item below is closed; the open M9
items are in the root [TODO.md](../TODO.md).

- [x] M9.1 `saengharness diag handoff-usage` — verify: tests red first; smoke row runs it on `.dev\` data
  — done (owner gate, 2026-10-26): every Claude profile by default, `--root`/`--since`/`--rows`;
  red E0432 `claude::handoff_usage` + diag_cli assert; handoff_usage 5/5, diag_cli 9/9; S9.33 on
  real transcripts (395 handoffs, 374 in `~/.claude`), 38.7 s
  ([handoff usage](claude.md#handoff-usage))
- [x] M9.2 `saengharness diag tokens` — verify: tests red first;
  smoke row
  — done (owner gate B, 2026-10-26): `--split` (group `side`), per-turn means (`avg billed`,
  `cache r`), `--since all`; red E0599 `Group::Side` / `mean_billed`; usage_report 7/7,
  usage_dashboard 24/24, commands 56/56; S9.32 live 3.3 s; `experience.jsonl` source not built
  (SQLite store)
- [x] M9.3 `saengharness diag smoke claude|agy` per model x effort, `--dir` per Claude profile, plus
  the usage smoke — verify: tests red first; smoke row runs real CLIs.
  Done 2026-10-31: `diag smoke claude|agy|usage` (`bot::diag_smoke`), `diag_smoke` 12 + `diag_cli::smoke_*` 3 passed (red by
  mutation 2), S9.40 live 29.1 s ([dev-scripts](dev-scripts.md#saengharness-diag-smoke))
- [x] M9.4 `saengharness diag procs` (stray-process lister) — verify: smoke row lists a real spawned child — done 2026-10-31: bot 10/10
  `diag_procs`, `diag_cli::procs_*` 1/1, smoke S9.41 lists the spawned `cmd.exe` as LEFTOVER then
  All clear; red by mutation (orphan `saengharness.exe` not counted: `left: [20]`)
- [x] M9.5 `saengharness claude-account prepare <dir>` — verify: tests red first; smoke on a temp dir — done 2026-10-31: `account::prepare` + `login_command`,
  `claude_account::prepare_*` 2 + `root_cli::claude_account_prepare_*` 1 (red: unresolved import),
  smoke S9.42 junctions the real `~/.claude` plugins/skills into a temp dir, rerun `nothing to do`
- [x] M9.8 `xtask deploy` + hidden start (Open 24: WT default terminal, `conhost.exe --headless`
  or CREATE_NO_WINDOW relaunch) — verify: unit test for the argv; agent never runs `deploy`
  (owner only), owner verifies no WT tab — done 2026-10-31 (owner gate C): no `xtask deploy`
  (`xtask install` deploys); `lifecycle::relaunch_hidden_if_shown` relaunches CREATE_NO_WINDOW from a
  visible console of its own; argv + decision tests 2 (red by mutation), smoke S9.44; open: owner
  checks no WT tab at the next logon
- [x] M9.10 `check-runtime` clean: 11 spawns moved onto `common::process::plain_command` / `std_command`
  (`Program::Git`, new `Program::Bsk(path)`, `Program::Chrome(path)`), 7 data literals in `ALLOWED` with
  reasons — verify: `check-runtime` 0 (`284 files`), clippy `--workspace --all-targets -D warnings` 0, clean release
  build 6m42s exit 0, `saengharness.exe` 73,333,248 bytes (2026-11-01, branch `2026-11-01-092411`; owner gate A:
  fix the code). Live smokes on the moved spawns: S9.46 (git/bsk/Chrome via `plain_command`, 0.5 s); bsk agent,
  own-Chrome launch, git guard, sloppy guard 4/4 pass, 6.8 s
- [x] M9.12b (owner 2026-11-01) a FAILED smoke row prints its own panic (`test_task::failure_of`; the panic line
  matcher also takes Rust 1.88's `thread '<name>' (<id>) panicked at`) — verified: xtask 178/178, tests red first
  (owner ref = `is not <package>...`, `--through` exit 1), smoke S11.99 3.1 s. S9.1 sweep failure: not
  reproducible (3/3 ok under `xtask smoke`, 1/1 with its sweep group); cause lost to the old
  `error: test failed` line, so the next sweep prints the panic
- [x] M9.12 `cargo xtask test --all` once (2026-11-01): exit 0 (4750 passed, 0 failed, 281 ignored; 202 s).
  Fixed + re-run alone, dated: S5.24 (follow-up multi-select labels blew Discord's 10,000-byte budget, 413
  `components=13044`), S8.10 (8766 held by the installed bot: free port fallback), S9.1 (passed alone, 17.8 s;
  failed in the sweep only). S5.4 needs a healthy llama.cpp server (`192.168.1.102:18080`; harness
  `connection kept dropping`): owner restarted it, rerun S5.4 `PONG` 50.1 s, dated
- [x] M9.10b (owner side request 2026-11-01, gate A+B+C) slow dashboard under many progress cards:
  `EditQueue::queue_edit_urgent` lane for dashboard repaints; card tick = max(5 s default,
  open cards x 250 ms); dashboard selects repaint with no `channel_message` lookups — verified:
  tests red first (`tick 1` before `dashboard`; `lookups 2 != 0`), bot live_progress/edit_queue/dashboard
  135/135; smoke S9.47 20.3 s (urgent edit landed 0.6 s before the first tick)
- [x] M9.10e (owner 2026-11-01) ask_user card gets the same ✅/❌ marks: already true (same
  `Router::answer` path), now pinned — router test red by mutation `[✅, ✅, ✅]`; smoke S11.98 2.1 s
- [x] M9.10d (owner side request 2026-11-01) follow-up card marks after a pick: ✅ on the picked
  letter(s), ❌ on the rest (multi claim stores its positions) — verified: tests red first (`left:
  [Some("✅"), Some("✅"), None]`), bot cards/action_card/router 54/54; smoke S11.97 2.6 s
- [x] M9.10c (owner side request 2026-11-01) edit-queue metrics: INFO `edit-queue: stats` every 60 s
  (depth, depth_max, queued, coalesced, landed + wait avg/max per urgent/plain lane) — verified:
  tests red first (`urgent` 0 != 1), edit_queue 33/33; smoke S9.48 9.8 s (urgent 353 ms, plain avg 1808 ms)
- [x] M9.13a kanban page restyled (owner, 2026-11-01): clean-room layout modelled on kanzo
  screenshots (sidebar boards, side panel editor, light/dark, keys n / Esc Ctrl+Enter), same
  `/api/kanban` — verify: `kanban_page` 8/8 pass; headless Chrome render on a mock API checked by
  eye (board, panel, both themes); smoke S8.3 page assert

## M9.16 owner requests 2026-11-01

- [x] Picks survive restart + reinstall: root cause = every install replayed `--replace-config` (saved `Config` answer, 8/8 install logs `seeded`) and reset `config.toml` harness picks; plain restarts lost nothing. `xtask install` seed now carries `common::config::picks::RUNTIME_PICKS` (5 keys); backend pick no longer moves the sub agent. Tests: common `config_picks` 5/5, xtask `install::tests` 15/15, bot `--test all` 2982/0; smokes S11.104 (0.1 s, control reproduces the reset) + S11.25 rerun (48.8 s, test channel)
- [x] M9.16.1 bot pings `<@DISCORD_OWNER_ID>` when a turn needs the owner (answer chunk 0, gate / ask card, goal / continue / chain / watchdog notices); `allowed_mentions` limits pings to the owner; no new key — verify: `out::tests` 30/30, `owner_mention` 5/5, bot lib 125/125, smoke S11.100 3.2 s
- [x] Lightpanda opt-in browser transport (`[browser] transport = "lightpanda"` / `!browser --lite`): spike in WSL (nightly 1.1.0-nightly.11471, 14 CDP calls ok, downloads + click_at refused), 6 harness + 2 bot tests, smoke S11.102 (open example.com + snapshot "Example Domain" 7.7 s, server stopped after) and S11.103 (fallback to launched Chrome)
  — verify: `smoke_browser_lightpanda::` 2 passed
- [x] `LEAD_WORKTREES` (default off): parallel lead lanes in own git worktrees (`<data>/lead-wt/<job>-t<n>`, branch `lead/<job>-t<n>`), merged `--no-ff` in lane order, conflict = abort + branch kept + note to the review turn; storage_cleanup prunes stale dirs — verify: `lead_worktree::` 8 ok, `storage_cleanup::` 3 ok, `lead_loop::` ok, smokes S9.49-S9.51 3 ok (0.91 s)
- [x] Multi-file embedded skills + logo-design / spec / converge (17 embedded): `crates/bot/src/skill_pack.rs` (build.rs shim) zips each
  `assets/skills/<name>/` with more than SKILL.md (logo-design: 1,462 files, 3.9 MB zip), extracted on first load
  to `<data>/skills-embedded/<name>/` only when the sha256 stamp changes; release exe 73,390,080 -> 77,112,832 B
  (+3.55 MiB); all 9 logo-design scripts exit 0 from the extracted dir (render via Chrome)
  — verify: `skills::` + `skill_pack::` 30 passed, check-tests-pass skips build scripts, `smoke_skills_multifile::` 1 passed (S11.105, 0.8 s)
- [x] oil-ui auto-pick (owner 2026-11-02, gates B + A): `oil-ui` v0.25.0 embedded as a multi-file skill, translated to English, update check + Pro prompts dropped; boot `skills::extract_all`, harness turns pass `SAENGHARNESS_SKILL_DIRS` (`<data>/skills-embedded`, `<data>/skills`; drafts skipped) so the `skill` tool lists them and the model loads one by description
  — verify: harness `skill` 8 passed, bot `skills::` + `backends::harness` 45 passed, `smoke_harness_skill::a_web_page_request_makes_the_model_load_the_embedded_oil_ui_skill` 1 passed (S11.114, 13.3 s: first call `skill oil-ui`)
- [x] Pin every test `ping -n` sleep with `-w` (owner 2026-11-02): IPv4 loopback echo times out on the host, a 4 s wait per echo; 30 sites in 21 files
  — verify: bot claude_warmup/diag_smoke/jobs/mcp_subagent/repetition/runner/verify_gate 285 passed, common process 66, memory observer_claude_link 33, xtask install 11, diag_cli 18; smokes diag_procs, work_host, prompt_eval_host, watch_long 5 passed
- [x] Bot skills reach the claude backend (owner 2026-11-02): each claude turn syncs `<data>/claude-skills/.claude/skills/` (junction per skill of `<data>/skills-embedded` + `<data>/skills`, drafts out) and passes `--add-dir <data>/claude-skills` after the repo
  — verify: bot skills:: + claude_run:: + backends::claude 98 passed (new tests seen red with the `--add-dir` loop off), `smoke_claude_skills::` 1 passed (S11.115, 9.7 s: `Skill oil-ui`)
- [x] `cargo xtask test --all` on main `77b5f79` after the M9.16 merges: 4810 passed, 0 failed, 294 ignored; tests 74.7 s, wall 228.6 s
- [x] Backend 🏢 provider pick moves the sub agent to the same profile (owner 2026-11-02, gate A): `Profiles::set_provider` writes `default_profile` + `sub_agent_profile` in one write; 🧮 still leaves it. Tests: bot `profiles::` + `dashboard::` + `backends::` 152 passed (2 failed before the fix); smoke S11.25 53.2 s
- [x] Backend 🧮 model pick moves the sub agent too (owner 2026-11-02): `Profiles::set_default` writes `sub_agent_profile` with `default_profile`; 🧩 pick still backend-neutral. Tests: bot `profiles::` + `dashboard::` + `backends::` + `harness` 249 passed (2 failed on the old code); smokes S11.25 + S11.104 + smoke_profiles 5/5, 91.3 s
- [x] `cargo xtask check-fmt` in `.githooks/pre-commit` (owner 2026-11-02): staged `.rs` blobs through `rustfmt --edition 2024`, compared (stdin `--check` exits 0 on a diff in rustfmt 1.10). Tests: xtask `check_fmt` 2 passed (failed first: messy judged clean); smoke S11.116 + all 7 smoke_git_hooks 238.5 s
- [x] Craft tools (owner 2026-11-03, gate A + name `craft`): `bot::rea` -> `bot::craft`, facade `craft_find`/`craft_schema`/`craft_call`, Craft Anything (`[craft] command`, default `craft-anything-cli mcp --deep --all-tools`) or REA, dashboard 🧰 toggle (SQLite `craft_provider`), one resolver `craft::resolve` per turn. Tests: bot craft:: 22 + dashboard::craft 2 + lifecycle/store 231 passed (resolver + dashboard tests red with the fallback removed: `left: None right: Some(Craft)`), root craft 6 passed; smokes S11.117 (4.2 s), S11.118 (0.5 s), S9.10/S9.11/S9.12/S9.13 (21.9 s)/S9.14 (12.9 s) passed

## Owner fixes 2026-11-04 (branch `2026-11-04-120207`)

- [x] F1 idle trips on Opus `max` (jobs 9b62a48a / 17231091): cc-api passes untranslated upstream
  events on as `event: ping`, the harness client counts them as keepalives — verify: S11.127,
  S11.123 pass. Result: stub 3/3 (pings + thinking beats exit 0 after 5.5 s at idle 2 s, silent
  control idle trip exit 4 at 2.45 s); live Opus `max` 46 keepalives in 48.6 s, longest silence
  1.7 s (before: 118.9 s)
- [x] F2 job 09bdfabf `Payload Too Large`: (B) cc-api/agy-api body limit 8 MiB -> 128 MB; (A) the
  harness trims old images once history holds > 6 MiB or > 20 of them — verify: 413 test red then
  green, image-trim smoke. Result: 9 MiB body red (connection reset by the cap) then 200 on both
  endpoints; trim test red (all 21 pictures sent) then green (newest 10); S11.124 stub 21 -> 6
  pictures, body 9.9 MB -> 2.85 MB; S11.125 live Haiku `DONE` on the trimmed session; S11.126
  live 9.4 MB body 200 `Red`
- [x] F3 craft `program not found on PATH: craft-anything-cli`: boot re-points a `[craft]`/`[rea]
  command` whose program is missing at the vendored copy; both commands carried across reinstall
  (`picks::RUNTIME_PICKS`) — verify: S11.119 extended, S11.118 against the vendored exe. Cause:
  all 5 config backups of 2026-11-04 hold the PATH form (each reinstall seeded it; the current
  VERSION marker never rewrote it). Result: heal test red (command as written) then green, carry
  test red (`carried: []`) then green; S11.119 PATH form + no-op extract -> real gateway
  `craft_call` `kind:pe` through the healed command (62 s); S11.118 on the installed bot's
  extracted exe: 315 tools, open + triage (0.24 s)
- [x] F4 harness thread pins its effort on the first turn (thread TH04 went
  Medium -> Max after a dashboard ⚡ pick): `harness_effort.txt` = `<profile>:<effort>`, one
  resolver for turn env, badge, usage and `!model` — verify: renderers-agree test, smoke
  S11.128. Result: thread test red with the pin unread (`left: Some("max") right: Some("high")`)
  then green; 108 passed (`backends::`, `model_resolve::`, `profiles::`); S11.128 upstream
  efforts `[medium, medium, max]`, pins `cc:medium` / `cc:max` (1.45 s)

## Open work — owner 2026-11-11 batch (main-channel rules, job-id scope, OpenCode Go bars)

Branch `2026-11-11-191454` (off the job-memory branch). Branch `2026-11-11-235703` fixes the hold
card's click (`saengharness:` prefix + the router's kind: the ✅ was acked and dropped) with
`commands::the_job_hold_send_click_queues_the_held_prompt_as_a_turn`.
- [x] M7 the ⏳ progress card of an `opencode_go` thread draws the 5h/7d/1m bars (owner
  2026-11-12, answer A: one `opencode_windows` read in `card_meter` at job start, `spawn_blocking`
  in `jobs.rs`) — verify: `backends::an_opencode_go_card_meter_draws_the_three_bars` red
  (`left: None`) then green; `jobs::` + `progress_harness::` 97 green; smokes S11.158 + S11.159 green
  1.7 s (gateway `7d 5 % / 1m 2 %`, ledger `5h 25 %`, card read back from Discord). The summary
  card's missing bars were the installed exe (built 2026-11-11 23:39, before `1dee5d6`): owner
  reinstalls after the merge.
- [x] M6 the hold card shows the ✅ alone (the ✖ cancels), the ✅ deletes the card when live
  progress is on, and a partial Go `/usage` payload no longer blanks the 5 h bar — verify:
  `job_hold::the_card_shows_one_send_button`,
  `commands::the_job_hold_send_click_deletes_the_card_only_with_live_progress`,
  `opencode_usage::a_partial_gateway_answer_keeps_the_ledger_windows`, smoke S11.157 updated.
- [x] M5 the hold card's ✅/❌ reach `Router::click` and the ✅ queues the kept prompt as a turn —
  verify: `commands::the_job_hold_*` (2) red before the fix, green after; smoke S11.157 asserts the
  posted ids carry the prefix.
- [x] M2 `bare_path` binds a folder in the main channel only; inside a thread the same text is an
  ordinary prompt — verify: `dispatcher::` 22 green, `lifecycle::` 67 green.
- [x] M3 a main-channel message with no folder path, no attachment and no `/agy` is ignored (no
  thread, no reply) — verify: `plain_text_in_the_main_channel_is_ignored`,
  `a_plain_message_in_the_own_channel_starts_nothing` and the foreign-channel no-write lifecycle test green.
- [x] M1 a job id from another repo (or unknown) holds the prompt behind a ✅ card and never
  reaches the LLM — verify: `job_hold::*` (4), `commands::the_job_hold_*` (2), `jobs::` hold gate,
  smoke S11.157; merged as `d17a25e`.
- [x] M4 5h / 7d / 1m bars for `OpenCode Go (Subscription)` — verify: `opencode_usage` (5 lib
  tests), `backends::opencode_windows_*` (2), `job_summary::` month bar, smoke S11.158 unticked
  (needs a live Go key); chose B: probe `GET <base>/usage` first, ledger fallback over
  `[saengharness] opencode_allowance_usd`. Merged as `11faec2`.

## Open work — K: `Claude (API Key)` anvil provider (owner 2026-11-10, gate B: config key `claude_api`)

Goal: a second Claude provider on the Anvil backend that connects with a plain Anthropic API key,
ext to the subscription one. Design (owner-approved): local endpoint `/claude_api/v1` on the memory
socket — cc-api's Messages translation without the Claude Code identity (no billing line, sentinel,
`metadata.user_id`, tool cloaking, CCH signature), `x-api-key` auth, beta set from OmniRoute's
`anthropic` provider (base set minus `oauth-2025-04-20` / `claude-code-20250219` /
`fine-grained-tool-streaming`). Study clone: `C:\1\_Python\OmniRoute`
(`open-sse/config/providers/registry/anthropic/index.ts`, `open-sse/config/anthropicHeaders.ts`).
The provider is NOT in `on_own_api`: the harness sends `[provider_claude_api] api_key` as `Bearer`,
the endpoint forwards it as `x-api-key`; no account pinning, no usage fetcher.

Tasks (each with tests + smoke per AGENTS.md):
- [x] K1 `cc_api::request::Mode` (`ClaudeCode(&Session)` | `ApiKey`) — ApiKey skips identity, keeps
  conversion/cache breakpoints/effort/max_tokens — verify: `request::tests` new ApiKey tests red
  first, existing ClaudeCode tests stay green.
- [x] K2 `claude_api` module (`serves`, loopback guard, `POST /claude_api/v1/chat/completions`) —
  Bearer→`x-api-key`, version `2023-06-01`, API-key beta set, stream/one-shot translation reused —
  verify: stub-upstream tests (headers + body shape + missing-key refusal) red first.
- [x] K3 wiring merge behind `[saengharness] claude_api` (example default `true`; keys.rs is generated
  from the example) — verify: `lifecycle` tests / boot test green.
- [x] K4 rename `cc` display to `Claude (Subscription)`; add provider `claude_api` display
  `Claude (API Key)` (same 4 models, after `cc`) in `backend_taxonomy.rs` — verify:
  `backend_taxonomy::tests` + `tests/smoke_backend_taxonomy.rs` updated, red first.
- [x] K5 config.example.toml: `[provider_claude_api]` + `[profile_claude_api]`/`_fable`/`_sonnet`/
  `_haiku` mirroring the cc profiles — verify: repair adds the sections to an older config
  (`config_repair` test), `check-config` exit 0.
- [x] K6 dashboard/lead_ui tests pinning `("cc", "Claude")` follow the rename — verify: those tests
  green after update.
- [x] K7 smoke `tests/smoke_claude_api.rs` (live, `#[ignore]`): a real turn through the local route
  with the key from `config.toml` — verify: row S11.151 in docs/smoke-checks.md (runs only once the
  owner sets `[provider_claude_api] api_key`).
- [x] K8 docs: `docs/claude-api.md` + README index row — verify:
  `check-smoke` exit 0 on commit.
- [x] K9 display `Fable 5.1` -> `Fable 5.2` (owner 2026-11-10; api id stays `claude-fable-5-1`) — verify: taxonomy + dashboard + claude/profile tests green.

Results (2026-11-10):
- K1: 2 ApiKey tests red first (`no cloak on a plain key`: left `Read` right `read_files`; billing prelude present), green after the Mode branches; 19 request tests passed (17 ClaudeCode unchanged).
- K2: 4 claude_api tests (upstream headers + body shape + blank key refuses with zero upstream hits + streaming; `serves()` prefix isolation from cc-api/agy-api); `cc_api::PING` made pub for the shared keepalive.
- K3: merged after the cc-api block in `wiring.rs`; `cargo test -p bot --lib` 173 passed.
- K4: 3 taxonomy tests red first (`left: "claude_api" right: "Claude (API Key)"`), green after; no-Discord taxonomy smoke green on the shipped example (providers cc, claude_api, deepseek, zai, agy, llamacpp).
- K5: `[provider_claude_api]` + 4 `[profile_claude_api*]` sections; repair covered by the generic section-add test; common config tests 133 passed.
- K6: 5 tests failed on the old label (dashboard 2, lead_ui 3), green after; jobs/job_summary/progress pins are fixture strings, untouched. Drive-by: `smoke_lead_picker`'s slot-select assert still expected bare `Anvil` since the 2026-11-06 `(Recommend)` suffix — stale on main, fixed in its own commit. The gate then caught `profiles::repair_adds_the_default_pairs_...`: its two pinned default-pair lists gained the 4 claude_api pairs, and its removed-pair scenario now removes every pair after zai (repair appends missing sections in example order, so a middle pair would swap with claude_api on the way back).
- K7: two live tests (one-shot + real `saengharness harness run`, Haiku) + a `key_from` parser test; S11.152 row unticked until a run with a real key.
- K8: page + README row + cc-api cross-link.
- K9: renamed in backend_taxonomy (both model lists) + `claude/profile.rs` CLAUDE_MODEL_CHOICES; tests backend_taxonomy (3 asserts), dashboard (4 pins), smoke_backend_taxonomy (2); docs/dashboard.md's ANVIL_PROVIDERS bullet also gains claude_api `Claude (API Key)` (stale from before K4).

## Open work — O: `OpenCode Go (Subscription)` anvil provider (owner 2026-11-11)

Goal: the OpenCode subscription's Go gateway as an Anvil provider — provider key `opencode_go`,
display `OpenCode Go (Subscription)`, shipped profile `[profile_opencode_go]` on
`deepseek-v4.1-flash`; a `Ping` turn must answer without an error. Study clone:
`C:\1\_Python\OmniRoute` (`open-sse/config/providers/registry/opencode/go/index.ts` base URL +
auth; `open-sse/utils/opencodeHeaders.ts` `applyCliDefaults` / `canonicalId` for the identity
headers). Wire fact (measured 2026-11-11 with a real Go key): `POST /zen/go/v1/chat/completions`
answers `400 MissingSessionID` without `x-opencode-session` and 200 with it; the pay-as-you-go
lanes (`/zen/v1`, `/inference/openai/v1`) answer `402 Insufficient balance` for the same key.

Tasks (each with tests + smoke per AGENTS.md):
- [x] O1 `common::llm::ClientConfig::headers` (validated at `new`, sent on every attempt and on
  `generate`; Debug prints names only) — verify: `client` unit + `llm_stream` wire test.
- [x] O2 `crates/harness` `SAENGHARNESS_LLM_HEADERS` (JSON object) → `ClientConfig::headers`; blank/
  `{}` = none, malformed = a named error — verify: `run::tests`.
- [x] O3 `bot::opencode_go` (canonical `ses_` / `msg_` ids, the header JSON, host match) +
  `backends::harness_turn::opencode_headers` in `profile_env` (provider on `opencode.ai` only) —
  verify: module tests + `harness_turn` test.
- [x] O4 taxonomy `opencode_go` `OpenCode Go (Subscription)` (models `deepseek-v4.1-flash`) +
  `[provider_opencode_go]` / `[profile_opencode_go]` in `config.example.toml` — verify:
  `smoke_backend_taxonomy` updated, `profiles` default-pair lists updated, `check-config` 0.
- [x] O5 docs + README row + `docs/llm.md` (the client's headers) — verify: `check-smoke` 0.
- [x] O6 smoke S11.153 `tests/smoke_opencode_go.rs` (live `#[ignore]`): the gateway refuses the
  headerless call, serves the minted identity, and a real harness `Ping` exits 0 — verify: row
  ticked after a live run with a Go key.

Results (2026-11-11):
- O1: `ClientConfig::headers` + validation (`invalid header name|value`), 7 client unit tests
  green, 19 `llm_stream` tests (new header wire test) green.
- O2: `HEADERS_ENV` JSON object → headers; 4 `run` tests green.
- O3: 3 `opencode_go` tests + 1 `harness_turn` test green; ids: `ses_` 30 chars, counter window
  `0xFFE`, stable per seed.
- O4: taxonomy gains `opencode_go` after `zai` (display `OpenCode Go (Subscription)`, model
  `deepseek-v4.1-flash` → `DeepSeek V4.1 Flash`); example pair after `glm53flashx`; repair adds it
  to an older file. `profiles` tests + `smoke_backend_taxonomy` / `smoke_profiles` lists updated.
- O5: `docs/opencode-go.md`, README row, `docs/dashboard.md` bullet, `docs/llm.md` client section.
- O6: live 2026-11-11 with the owner's Go key (read by the smoke from the installed
  `[provider_opencode]` section, never copied): headerless `Ping` → `400 MissingSessionID`; with
  the minted identity → 200 `Pong 🏓` in 3.0 s; the real `saengharness harness run`
  (`deepseek-v4.1-flash`, `Ping`) exit 0 with an answer (2/2, 37.5 s). Row S11.153 ticked.

## Open work — U: drain-then-swap install (owner 2026-11-09, gate A; approved with B: no 30-min card)

Goal: `install.cmd` never kills a running LLM turn. Install builds and drops the new exe beside
the running one; the bot stops taking new turns, waits until idle, swaps the exe by rename and
self-restarts; queued owner messages run on the new exe. Spike: [spikes](spikes.md)
`#swap-a-running-exe-on-windows-2026-11-09-owner-gate-a-drain-then-swap-install` (rename ok, overwrite
`os error 32`, delete of `.old` only after exit).

Design:
- Handoff = one file in `<dir>`: `saengharness.exe.new` present = update staged (no flag file: a
  flag removed after the swap could drop a `.new` an install staged in between). Install copies
  the build to `saengharness.exe.new.tmp`, then renames it over `.new`, so `.new` is always complete.
- Repeated installs (owner 2026-11-09): each one replaces `.new` (not running, so no lock); the bot
  swaps whatever `.new` holds at swap time = the newest build. A `.new` staged after the swap is
  seen by the successor's own update loop, which drains again.
- `xtask install` (`xtask/src/install.rs`), only when a process runs `<dir>\saengharness.exe`
  (today's `stop` match): config seed / `--replace-config` / edits first (the bot reads config at
  boot), then stage `.new`, print `install: update staged ...; the bot swaps it in when no job
  runs`, exit 0; no stop/copy/start. No running bot = today's path (copy + start), a stale `.new`
  removed. New flag `--now` = today's kill-and-copy (escape hatch).
- Bot: `update` module (`crates/bot/src/update.rs`), loop started at READY next to idle restart,
  tick 10 s:
  1. `.new` seen -> state `Draining{since}`; INFO `update: staged bytes=..`; main channel `t!`
     notice "update waiting for N running jobs".
  2. While draining, `Jobs::start_with` parks new jobs (owner messages, card turns, goal-loop and
     follow-up chains) in `pending: Vec<Job>` instead of spawning; each parked job's thread gets
     `t!` "queued until the update finishes". `Job` gains nothing; parked jobs persist to SQLite
     table `update_queue (channel, body JSON)` so the successor replays them (migration step N).
  3. `busy_reasons(..)` (reused from idle restart) empty -> swap: rename `saengharness.exe` ->
     `.old` (delete a leftover `.old` first), `.new` -> `saengharness.exe`; then
     `restart_now(true, dashboard, "update <build>")`. A rename failure -> undo the first rename,
     ERROR `update: swap failed`, state back to Normal, parked jobs started, notice.
  4. No time limit (owner 2026-11-09, B): draining waits as long as jobs run; one WARN
     `update: still draining` every 30 min with the busy reasons. Escape hatches: `install --now`,
     or the dashboard 🔁 restart (= swap now).
- Successor boot: after `--wait-pid`, delete `saengharness.exe.old` (WARN on failure, retried next
  boot); replay `update_queue` rows into `Jobs::start` then delete them.
- Out of scope: injecting a "save your work" message into a running turn (harness steering not
  built; `claude -p` takes no mid-turn input); a finished turn's session is already saved.
- Sibling paths: the idle-restart loop must not self-restart while draining (it would  restart onto the old exe) — it skips when state != Normal. The dashboard 🔁
  restart while draining = swap now.

Tasks (each with tests + smoke per AGENTS.md):
- [x] U1 `xtask install` stages `.new` when the bot runs; `--now` keeps the old path —
  verify: `install::tests`, smoke S10.32. Done: `stage`/`staged`/`clear_stage`/`running` +
  `--now`; xtask `install::tests` 22 passed (stage test red with a skip-if-exists mutation:
  `left: Ok(3) right: Ok(5)`); S10.32 400.5 s. Incident: the smoke's first draft lacked
  `--no-start` and booted a real bot from `%TEMP%` (lesson in docs/agent-lessons.md#smokes).
- [x] U2 `bot::update` drain state + parking in `Jobs` + `update_queue` table — verify: jobs tests
  (parked while draining, started on cancel, replayed after reopen), red first. Done: `Jobs::{begin_drain,
  end_drain, replay, park}`, migration step `update::SCHEMA`; 2 jobs tests red with parking off
  (`ran while draining: ["parked prompt"]`, `left: 0 right: 1`), green after; S10.34 notices read
  back from the test channel. Deviation: no idle-restart skip (it restarts only when idle = when the
  swap fires; any `restart_now` swaps `.new` first), docs/update.md.
- [x] U3 swap + restart + successor cleanup (`.old` delete, replay) — verify: unit test over a temp
  dir (rename order, undo on failure); smoke S-new: real built exe in a temp dir drains a fake
  busy job, swaps, successor boots from the new image. Done: `update::{swap, remove_old, decide}`,
  `Bot::update_loop`; `update::tests` 4 green (undo mutation red: `NotFound`, exe missing); S10.33
  swaps under a running process, new exe runs, `.old` gone after exit. A full bot drain in Discord
  not driven (second real bot on the token).
- U4 dropped (owner 2026-11-09, B: no 30-min card; draining waits).
- [x] U5 docs: `docs/dev-scripts.md#install`, new `docs/update.md`, `docs/idle-restart.md`
  (skip while draining), README row. Done: docs/update.md,
  idle-restart note, dev-scripts install, README Ops row.
- Merge only after U3: U1 alone stages updates nobody swaps in.

## Open work — CU: computer use (owner 2026-11-10, gate C: hermes-clone on vendored cua-driver)

Goal: a base tool set of every Anvil thread (owner 2026-11-10: no `!tool on` bundle, no consent
card; a model call runs at once) that drives the owner's Windows desktop like
hermes-agent's `computer_use` (`tools/computer_use/` in `https://github.com/nousresearch/hermes-agent`
@ `396fe52b`): one compact tool `computer_use {action, ...}` with a sticky window target, plus the
craft-style gateway `computer__find/schema/call` over the raw driver. Driver: `cua-driver` 0.21.0
(`https://github.com/trycua/cua`, Rust, stdio MCP, 57 tools, `tools/list` 158 KB), zip
`cua-driver-rs-0.21.0-windows-x86_64-binary.zip` sha256
`d63f6a78e65afc06524048f5557fed36cdf01f0a8a680236e93c9a2fb3587f44` (hermes `pm/lock.json`),
vendored at build time like craft. Spike facts (2026-11-10, `spikes/cua`): init 0.07 s,
`list_windows` 0.35 s (`structuredContent.windows[{pid, window_id, app_name, title, bounds,
is_on_screen, minimized, z_index}]`), `get_window_state {pid, window_id}` 0.4 s = `elements[]`
(`element_index`, `role`, `label`, `frame`) + `tree_markdown` + one `image/png` (760 KB b64 for a
1456x782 window), `get_desktop_state` = full-screen PNG, `screenshot` refused (`Permission denied:
no reviewed risk classification`), telemetry on by default (`CUA_DRIVER_RS_TELEMETRY_ENABLED=0`
turns it off), click/type/key go background (no focus steal).

- [x] CU1 vendor: `vendored_build` lands `cua.zip` (pin + sha, cache like craft), `vendored`
  extracts `<data>\vendor\cua-driver\` (every file: `cua-driver.exe` needs `cua-driver-uia.exe` +
  `cua_driver_sdk.dll`) and writes `[computer] command` (runtime pick) — verify: unit tests in
  both modules (pinned mode no API, exact exe name, command_for), `config_picks` test. Done
  2026-11-10: `vendored_build` 16 tests, `vendored` 30, `config_picks` 7 green; smoke S11.119
  3 bundles, `cua-driver 0.21.0`, 30.34 s.
- [x] CU2 `crates/bot/src/computer.rs`: `[computer] command` argv (shlex), `turn_env`/`from_env`
  (`SAENGHARNESS_COMPUTER_ARGV|CATALOG`), child env = `craft::ENV_ALLOW` + `CUA_DRIVER_RS_TELEMETRY_ENABLED=0`,
  gateway specs `computer__find/schema/call` (reuses `roblox::{render, Reply}`) — verify:
  `crates/bot/tests/computer.rs` with a `Server` stub. Done 2026-11-10: 12 tests green.
- [x] CU3 `computer_use` tool: schema = hermes `COMPUTER_USE_SCHEMA` minus `pid/window_id/
  delivery_mode/bring_to_front/raise_window` (ponytail: background only; `foreground` on
  request); actions `capture(mode=som|vision|ax, app?)`, `click/double_click/right_click/
  middle_click(element|coordinate, modifiers)`, `drag`, `scroll`, `type`, `key`, `set_value`,
  `wait(≤30)`, `list_apps`, `list_windows`, `focus_app(app)`, `launch_app(app)`; sticky target
  (pid, window_id, snapshot_id) from the last capture, `app=screen` = `get_desktop_state`;
  `capture` text = elements as `[i] Role "label"` lines (cap 100) + picture (PNG → JPEG ≤ 1 MB
  b64 via `image`), `capture_after` — verify: stub tests per action (args the driver gets, refusal
  without a target, element cap, image shrink). Done 2026-11-10 (in the 12 above).
- [x] CU4 wiring: `harness_turn` sets `computer::turn_env` on every Anvil turn (no bundle, no
  `UNLOCKABLE` entry, no `tool_ui` row), `harness_builtins` tools (generalize `RobloxTool` →
  one MCP host tool type `McpHostTool`), `config.example.toml` `[computer]` — verify:
  `backends::harness_turn_carries_the_computer_driver_without_any_unlock`, `harness_builtins`
  tests, `check-config`. Done 2026-11-10: backends 1 + harness_builtins 19 green, check-config ok.
- [x] CU5 docs + smoke: `docs/computer.md`, README row, dispatch.md bundle list, craft.md vendored
  list, agent-lessons if bitten; `tests/smoke_tool_computer.rs` S11.151
  (real driver: list_windows, capture of a window, click by element on a harmless target, real
  DeepSeek turn with nothing unlocked) — verify: smoke green. Done
  2026-11-10: S11.151 11.2 s + 4.6 s green (list 0.56 s, capture 0.72 s, `HAVE_COMPUTER 8`).

## Spec — Anvil backend: one taxonomy, one set of display names

Status: done 2026-11-06, every §7 step ticked; moved verbatim from the root `TODO.md` (headings
one level down). §6 holds the owner's answers (2026-11-05).

Read the spec part before touching code. Everything here is decided by the owner, so do not
re-litigate it; agent assumptions are marked *(assumed)* (llama.cpp names §1.1–1.2, Pro vision §3.1).

### 1. Goal

Three backends, three Discord-facing names, and only the first one drills down:

| # | backend key (target) | what it is | Discord display |
|---|---|---|---|
| 1 | `anvil` | this bot's own engine (`saengharness harness run --headless`) | **Anvil** |
| 2 | `claude` | Claude Code CLI, headless | **Claude** |
| 3 | `agy` | the agy CLI (Antigravity / Gemini CLI) | **Gemini** |

`claude` and `agy` are leaves: a thread picks the backend and nothing else.
`anvil` opens three further levels, in this fixed order.

#### 1.1 Anvil level 1 — providers (display order matters)

| # | provider key | meaning | Discord display |
|---|---|---|---|
| 1 | `cc` | Claude Code native API (the bot's cc-api) | **Claude** |
| 2 | `deepseek` | DeepSeek API | **DeepSeek** |
| 3 | `zai` | Z.ai / GLM | **Z.ai** |
| 4 | `agy` | agy CLI native API (agy-api) | **Gemini** |
| 5 | `llamacpp` | local llama.cpp server (`[provider_llamacpp]`) | **llama.cpp** *(assumed: the owner fixed the slot, not the name)* |

Order confirmed by the owner (2026-11-05, §6 #1 and #3).

#### 1.2 Anvil level 2 — models under each provider (display order matters)

| provider | models in display order | Discord display |
|---|---|---|
| `cc` | `claude-fable-5-1`, `claude-opus-5-5`, `claude-sonnet-5-5`, `claude-haiku-5-5` | **Fable 5.1**, **Opus 5.5**, **Sonnet 5.5**, **Haiku 5.5** |
| `deepseek` | `deepseek-v4-pro`, `deepseek-flash` (§3.1) | **DeepSeek-V4-Pro-0813**, **DeepSeek-V4.1-Flash-1017** |
| `zai` | `GLM-5.3`, `GLM-5.3-FlashX`, `GLM-5.3-Flash` | **GLM-5.3**, **GLM-5.3-FlashX**, **GLM-5.3-Flash** |
| `agy` | `gemini-3.8-flash` | **Gemini-3.8-Flash** |
| `llamacpp` | `[profile_llamacpp] model` (today `default`) | that `model` value verbatim *(assumed)*: the local server's model changes, so a name fixed in the code table would go stale |

Note today's config order is different and must be re-ordered: profiles are
`cc` (opus) → `cc_fable` → `cc_sonnet` → `cc_haiku`, and zai is `glm53` → `glm53flash` → `glm53flashx`.

#### 1.3 Anvil level 3 — efforts under each model (display order matters)

| models | efforts (display order) |
|---|---|
| Fable 5.1, Opus 5.5, Sonnet 5.5, Haiku 5.5 | **Low**, **Medium**, **High**, **Extra**, **Max** |
| DeepSeek-V4-Pro-0813, DeepSeek-V4.1-Flash-1017 | none — no effort picker at all |
| GLM-5.3, GLM-5.3-FlashX, GLM-5.3-Flash | none — no effort picker at all |
| Gemini-3.8-Flash | **Low**, **Medium**, **High** |
| llama.cpp's model | none — no effort picker at all (no `efforts` key today) |

Today's stored keys are `low,medium,high,xhigh,max`; the new names are display only —
`xhigh` shows as **Extra**, `max` shows as **Max**, and the wire value does not change.

### 2. What that means for the existing code

The keys `harness` and `gemini` are *renamed*, not added:

- `crates/bot/src/dispatch.rs:27` — `BACKENDS = ["gemini", "claude", "harness"]` → `["anvil", "claude", "agy"]`
  (keys done in steps 1-2; step 3 ordered them `["anvil", "claude", "agy"]`)
  (mind the display order the owner wants: Anvil, Claude, Gemini ⇒ keys ordered the same way the
  cards render them).
- `crates/bot/src/thread_naming.rs:19-24` — the one label resolver: `harness` → `Anvil`,
  `gemini` → `Gemini`, `claude` → `Claude`; `MODEL_BOX`/`NO_SESSION` follow the new keys.
- `crates/bot/src/capabilities.rs:173` — `cap("harness", …, "crates/harness/src/lib.rs", "docs/harness.md")`
  names the **engine crate**, not the backend key: leave it alone unless the owner wants the crate
  and the doc page renamed too (not in scope as written).
- `crates/bot/src/profiles.rs` — `LABEL_SEP`, `label()`, `sub_agent_rows()` (`:119`),
  `sub_agent_pick()` (`:131`), `profile_for()` (`:99`): every `harness:<profile>` value becomes
  `anvil:<profile>`; `harness::PROFILE_KEY_PREFIX` (`crates/bot/src/harness.rs:38`) follows.
- `crates/bot/src/model_resolve.rs`, `kanban_api.rs:238`, `prompt_eval/mod.rs:36-37`, `lead/mod.rs:47`,
  `jobs/summary.rs:23`, `budget.rs`, `turn_usage.rs:141` (`WHERE backend = 'harness' OR backend LIKE 'harness:%'`),
  `session.rs:481`, `daily_work.rs`, `dashboard.rs:1435`, `dispatch/commands.rs:1040`,
  `read_gate.rs`, `self_repair.rs` (layer name `harness`), `memory_tool.rs:29` (`ORIGIN`),
  `thread_naming`, `prompt_eval/embeds.rs:213`, `models` stores.
- Config: `config.example.toml` `[saengharness] backend = "harness"` (:204) and the `[harness]` table
  (:129, `default_profile`, `sub_agent_profile`). Rename the table too so a grep for the old key
  finds nothing (the table name is not user-visible, the backend value is — keep the value alias
  2.1 describes). Done (step 1, commit 3): `[anvil]`, old name read via `legacy.rs`, repair
  renames it in place; the engine env names (`HARNESS_VISION`, `HARNESS_LOG_LEVEL`) stay.

Scale of the rename, measured 2026-11-04 (`git grep` over tracked files): the literal `"harness"` /
`'harness'` / `harness:` appears **913 times across 182 files**, and `"gemini"` **222 times** (many of
those are the CLI/model name, not the backend key). Plan it as its own commit series, mechanical
first, semantics second.

#### 2.1 Stored values must not break

Backend keys are persisted as text (the sessions table, `turn_usage`, cost/budget rows,
kanban/lead slots, and each thread's `profile.txt` pin). Migration plan:

1. Resolver accepts the old keys as aliases on read: `harness` → `anvil`, `harness:<p>` → `anvil:<p>`,
   `gemini` → `agy`.
2. A one-shot backfill rewrites stored rows on boot (log the row count once; idempotent).
3. Write paths only ever emit the new keys.
4. Keep the alias read path for at least one release; add a test that an old row still renders the
   right label.

### 3. One resolver for display names and order

The owner's names and order are product facts, so they get one table and every renderer reads it
(dashboard selects, cards, `!backend`/`!model`/`!effort` replies, kanban, lead, prompt-eval, jobs
summary). Do not scatter strings.

Proposed shape (name it deliberately; `backend_taxonomy` reads well next to `thread_naming`):

```rust
pub struct Provider { pub key: &'static str, pub display: &'static str, pub models: &'static [Model] }
pub struct Model { pub profile: &'static str, pub model_id: &'static str, pub display: &'static str,
                   pub efforts: &'static [Effort] }   // empty = no effort picker
pub struct Effort { pub key: &'static str, pub display: &'static str }  // xhigh -> "Extra"
pub const ANVIL_PROVIDERS: &[Provider] = &[...];  // cc, deepseek, zai, agy, llamacpp
```

Rules:
- Array order **is** display order; no `sort()` anywhere.
- The same word names two different levels on purpose (**Claude** is both a backend and Anvil's
  provider; so are **Gemini** and the `agy` pair): every renderer must show the level, and a
  `claude` / `agy` thread must never show a provider/model/effort box. One test asserts that.
- One test per fact asserting two renderers agree (dashboard select `default=` vs a card line) when
  the stored key and the display name differ — e.g. stored `anvil:cc_fable` must render
  **Anvil · Claude · Fable 5.1 · Extra** in both places.
- A model with `efforts: &[]` renders no ⚡ select (not an empty one), same for a provider with one
  model — check what the dashboard does today for `[provider_llamacpp]`/`[provider_deepseek]`
  (no `efforts` key ⇒ no ⚡) and keep that behaviour.

Config stays the source of *ids* (`provider`, `model`, `context_tokens`, `max_output_tokens`,
`efforts`), the code table is the source of *names and order*. If the implementer prefers config
(`display = "Fable 5.1"` per `[profile_*]`), every new key needs a default in `config.example.toml`
and a `keys::NAME` const, and the order still has to live somewhere explicit.

#### 3.1 New models to add

`DeepSeek-V4-Pro-0813` and `DeepSeek-V4.1-Flash-1017` are DeepSeek's *model versions*, not API ids
(owner 2026-11-05; [DeepSeek Models & Pricing](https://api-docs.deepseek.com/quick_start/pricing),
read 2026-11-05). Wire ids:

- Flash = the existing `[profile_deepseek]`, no third entry. Its id moves from the legacy
  `deepseek-v4-flash` (still accepted, served by DeepSeek-V4.1-Flash-1017 at the Flash price) to the
  docs' recommended `deepseek-flash` (owner gate, 2026-11-05):
  - `config.example.toml`: `[profile_deepseek] model` and `[pricing_deepseekflash] model` =
    `deepseek-flash`.
  - Repair never rewrites an existing value ([config](config.md)), so an installed
    `config.toml` gets a boot migration shaped like `profiles::seed_peak`, run after `seed`
    (`src/main.rs:543-554`; `seed` can still copy an old `[anvil] model` into
    `[profile_deepseek]`): every `[profile_*]` on a DeepSeek-host provider
    (`profiles::DEEPSEEK_HOST`) with model `deepseek-v4-flash`, and every `[pricing_*] model =
    "deepseek-v4-flash"`, become `deepseek-flash`; one write, idempotent, logged once. A profile on
    another host keeps its id (that API's ids differ).
  - Pinned threads follow: harness pins are profile names (`profile.txt`, `harness:<profile>`); the
    model comes from the profile each turn (`Models::backend_profile`, never `model.txt`).
  - Wire ids outside config switch too: the observer's `LinkId::DeepSeek`
    (`crates/memory/src/observer/chain.rs:55`, its `ChainSpec.model`) and the `base3` / `browser`
    agent defaults (`crates/harness/src/agent.rs:16-17`, used when `--model` is absent); docs
    `docs/observer.md:33`, `docs/architecture.md:259`, `docs/harness.md:40,852`, `docs/config.md:110`.
  - Pricing: the embedded table already prices `deepseek-flash` (`exactOnly`, same rates as
    `deepseek-v4-flash`); `turn_usage` rows store their `cost_usd` at insert, so no backfill. Old rows
    keep `model = 'deepseek-v4-flash'`: `!tokens` / `diag tokens` grouped by model split the two ids.
  - Scale (2026-11-05): `deepseek-v4-flash` on 64 lines in 33 files (TODO, done-log and the pricing
    JSON excluded), most in tests and smokes.
- Pro = a new `[profile_*]` with `provider = "deepseek"`, `model = "deepseek-v4-pro"`;
  `[pricing_deepseekpro]` already prices that id. Docs: both models 1M context, 384K max output
  (`[profile_deepseek]` caps context at 256000).
- Pro takes no image input (docs: Vision "Not supported"; Flash has it), but `[anvil] vision` is
  one global switch (`crates/bot/src/backends/harness_turn.rs:40`): the Pro entry needs vision off
  for its turns, or a screenshot reaches a model that cannot read it *(assumed; API reply untested)*.

### 4. `!lead` sub-agent picker = the dashboard picker

Today `lead/mod.rs:513 sub_backends()` returns raw backend strings
(`["claude", "harness", "harness:<profile>"..., "gemini"]`) and the chain card labels each slot with
that raw string (`format!("{backend}#{number}")` when repeated).

Owner: the sub-agent picker for `!lead` must use the same selection pattern as the dashboard —
backend first, then (only for Anvil) provider → model → effort, with the same display names and
order. Reuse `dashboard::select` (`crates/bot/src/dashboard.rs:1781`) and the taxonomy table above;
the lead card renders each slot through the same label resolver as every other renderer, and a
slot's stored value stays `anvil:<profile>` (or `claude` / `agy`).

Acceptance: pick Opus 5.5 at Extra in `!lead` and the slot card, the dashboard and a job summary all
print **Anvil · Claude · Opus 5.5 · Extra**; switch the sub to `agy` and every renderer drops the
provider/model/effort boxes.

### 5. Verification the repo's hooks will demand

- One branch per task, named `YYYY-MM-DD-HHMMSS`, in its own worktree; never commit on `main`.
- `cargo xtask gate` runs on commit (names, runtime, branch, author, fmt, config, lang, silent,
  smoke, tests, coverage ≥80% of staged files, tests 100%) and rejects otherwise.
- Any new or changed test needs a live `#[ignore]` smoke that drives the feature for real (Discord
  test channel for UI), and a dated row in `docs/smoke-checks.md`.
- `config.example.toml` must carry every config key used, with its default.
- Docs to update in the same change: `docs/harness.md` (the backend's page — rename or add
  `docs/anvil.md`), `docs/dashboard.md`, `docs/lead.md`, `docs/dispatch.md`,
  `docs/config.md`, `docs/token-usage.md` (pricing keys per new model), and the README's backend row.
- Discord text the bot posts follows the UI language; prompts to backends stay English.

### 6. Owner answers (2026-11-05) — formerly Blocked

1. **Provider order:** `cc, deepseek, zai, agy` (the list order).
2. **DeepSeek ids:** the two names come from DeepSeek's docs and are display only. Pro calls
   `deepseek-v4-pro`; Flash stays the one existing entry (`[profile_deepseek]`, not a third) and
   switches to the docs' recommended id `deepseek-flash`, with a boot migration of the old value
   (owner gate, 2026-11-05; §3.1).
3. **`llamacpp`:** kept as the fifth provider, after `agy` (§1.1).
4. **`craft`:** not a provider: it is the tool server the LLM calls. `[craft] provider` only picks
   `craft` or `rea` (`crates/bot/src/craft.rs:25`); the picker reads `[provider_*]` sections only
   (`crates/common/src/config/profiles.rs:157`).

### 7. Suggested commit order

1. [x] `anvil`: pure rename `harness` → `anvil` (mechanical, aliases on read, backfill) plus the
   Discord label **Anvil**; no other UI change. Done 2026-11-05 on branch `2026-11-05-074158`:
   - Commit 1: key `anvil` / `anvil:<p>`, label Anvil; old key read (`harness::OLD_KEY`,
     `thread_naming::ALIASES`, `!harness` / `!backend harness`); backfill = last `bot::MIGRATIONS`
     step (`ANVIL_BACKFILL`, `store: migrated` logs `rows`). S11.130 on a snapshot of the
     installed db: 209 old keys -> 0, rows unchanged, 6 ms.
   - Commit 3 (owner gate, 2026-11-05): the `[harness]` table is `[anvil]` (`keys::ANVIL_*`);
     `[harness]` / `HARNESS_X` still read through `legacy.rs` (file only, `[anvil]` wins per key);
     startup repair renames the table in the file (`migrate::rename_on_boot`, log
     `config: renamed`), so the installed `config.toml` moves on the next boot and the repo-root one
     at the next install; the engine's own env keeps its name (`HARNESS_VISION`,
     `HARNESS_LOG_LEVEL`). S11.132 (real exe boot renames it) and S11.133 (repair on a copy of the
     installed config: 281 settings unchanged) pass.
   - S11.131 (real Discord thread rename) passed 2026-11-06.
2. [x] `agy`: rename the `gemini` backend key (same shape). Done 2026-11-05 on branch
   `2026-11-05-200039`: key `agy` (`model_resolve::AGY`), label still **Gemini**; old key read
   (`agy::OLD_KEY`: `thread_naming::ALIASES`, `canonical_key`, `canonical_backend`, `!gemini` /
   `!backend gemini`, the old `gemini_model` / `gemini_effort` thread pins); backfill =
   `AGY_BACKFILL`, the last `bot::MIGRATIONS` step (eval JSON: only the `target` / `judge`
   fields, so an arm named `gemini` keeps its name); `install.ps1` offers `anvil` / `claude` /
   `agy`. S11.135 on a snapshot of the installed db (0 `gemini` keys there, seeded rows
   2 -> 0, 17 ms). Display order Anvil, Claude, Gemini waits for step 3 (`BACKENDS` keeps the
   old order).
3. [x] `backend_taxonomy`: the table + display names + order, dashboard and cards switched to it.
   Done 2026-11-05 on branch `2026-11-05-224346`: `crates/bot/src/backend_taxonomy.rs`
   ([dashboard](dashboard.md#backend-taxonomy)); `BACKENDS` = anvil, claude, agy;
   `profiles::label` = `Claude · Opus 5.5` (badge, embed, `!model`, thread-name box); summary
   `🤖 Anvil ▸ Claude ▸ Fable 5.1 ▸ 🎚️ Extra`; 🏢 / 🧮 / ⚡ and 🧩 selects show display names in
   taxonomy order (values unchanged). S11.136 passes (Discord half 2026-11-06).
4. [x] DeepSeek: Pro profile, Flash id `deepseek-flash` + its boot migration (§3.1). Done
   2026-11-05 on branch `2026-11-05-231303`: example `[profile_deepseek_pro]` (`deepseek-v4-pro`,
   256000 / 384000); `[profile_deepseek]` + `[pricing_deepseekflash]` = `deepseek-flash`; boot
   `profiles::migrate_flash_id` ([config](config.md#deepseek-flash-id)); observer link and
   `base3` / `browser` defaults on `deepseek-flash`; `deepseek-v4-pro` turns get
   `HARNESS_VISION=false` (`harness_turn::TEXT_ONLY_MODELS`). S11.137: real boot migrates a temp
   config; installed-config copy moves `profile_deepseek` + `pricing_deepseekflash`; live half
   2026-11-06: Pro and Flash answer `PONG`; Pro takes an image part with HTTP 200 but sees
   `[Unsupported Image]` (silent drop), so vision stays off for it.
5. [x] `!lead` sub-agent picker on the dashboard select pattern. Done 2026-11-06 on branch
   `2026-11-06-010408` (owner gate A: every slot's selects on one card; an Anvil slot's effort
   pins only the sub thread): 🤖 Anvil / Claude / Gemini, then 🏢 / 🧮 / ⚡ (Anvil) or 🧮 / ⚡
   (claude / agy); one label `Lead::slot_label` (card, `ChainEntry.label`, the sub's summary)
   = `Anvil · Claude · Opus 5.5 · Extra` (lead.md deleted 2026-12-04 with `!lead`). S11.138 passes (Discord half
   2026-11-06).
6. [x] Docs and smokes for each of the above, in the same commits. Closed 2026-11-06 on branch
   `2026-11-06-094644`: S11.131 / S11.136 / S11.137 / S11.138 all halves pass (`.dev/config.toml`
   = copy of the root config); duplicate smoke row S11.120 renumbered S11.139 for
   `smoke_cc_api_stop_reason`. Spec moved to
   [done-log-2026-11](#spec--anvil-backend-one-taxonomy-one-set-of-display-names).

### 8. Out of scope

- Behaviour changes to the three backends themselves (timeouts, keepalive, context rollover).
- Renaming the `saengharness harness run` subcommand or the `crates/harness` crate (the `[harness]`
  config table *is* renamed in step 1; the crate and the capability row stay).

## Unattended goal loop (owner 2026-11-14, gate D)

Goal: `!goal go` keeps a backend working overnight until every acceptance item is met.
- [x] G1 prompts say "unattended run" (no approval asks); loop pauses only on `ask_user` / open
  gate, not on reply wording — verify: `jobs::a_goal_loop_keeps_going_past_a_question_in_the_reply_text`
  seen failing on the old pause rule (`the question did not stop the loop`), green after.
- [x] G2 failed loop turn -> armed one-shot retry in the scheduler (parsed limit reset + 60 s, else
  2..30 min backoff), 5 in a row stop; owner kill / session-limit picker skip; `!goal stop`/`clear`
  and a chained turn drop it — verify: `jobs::a_failed_goal_loop_turn_schedules_a_retry_and_the_fifth_stops_the_loop`,
  `jobs::a_chained_goal_turn_drops_the_pending_retry`, `commands::goal_go_starts_the_loop_and_goal_stop_ends_it`.
- [x] G3 `SAENGHARNESS_GOAL_MAX_HOURS` 12 (1..=168) -> `loop_until`; `goal_continuations` 200
  (1..=2000) — verify: `goal::a_started_loop_carries_its_deadline_and_stops_chaining_past_it`,
  `jobs::a_goal_loop_past_its_time_limit_stops`.
- [x] G4 item-less goal never loops; `!goal add <item>` (owner-only) — verify:
  `goal_ui::confirming_a_goal_without_items_starts_no_loop_and_says_how_to_add_them`,
  `goal::loop_step_continues_only_while_items_are_open`.
- [x] G5 smoke S6.20 green 293 ms; bot `goal:: goal_marker:: goal_ui:: jobs:: commands:: i18n::
  lounge:: scheduler:: router:: log_fields` 323/323 green 2026-11-14.
- Unverified: a real overnight run on a real backend; the Discord retry/time/error lines.

## Open work — job memory in a new thread (owner 2026-11-11, gate A)

Goal: `ทำงานต่อจาก job <id>` in any thread makes that job's memory reach the backend in the same
prompt, and the carry-over brief names each unfinished job's id.
- [x] J1 `memory::job_memory` (`job_ref`, `render_job`, `job_not_found`,
  `SAENGHARNESS_JOB_MEMORY_MAX_CHARS`) + `turn_memory` job slot first + `job_block` over
  `registry_turns`/markers/transcript + `PendingJob.job_id` in the brief — verify: memory 364
  tests green, bot `memory_inject::` 14 green, `jobs::` 80 green 2026-11-11.
- [x] J2 S11.155 green: the real-turn half needs a rerun after the claude 5-hour reset (the
  injected block half passed 2026-11-11; the turn answered with the limit notice). Done
  2026-11-15 with two jobs (owner: several ids in one prompt, `job_refs`): the real haiku turn
  answered `ORCHID-42 LOTUS-7`, both blocks in the named order.
- [x] J3 Several job ids in one prompt (owner 2026-11-15) — `job_refs` (every id, named order,
  once), one block per id, `held_job` checks every id (one card per foreign id) — verify: red
  first (`backends::a_prompt_naming_two_jobs_carries_both_jobs_memory_in_order`: only the
  first `## Job` block; `backends::the_job_hold_checks_every_named_id_one_card_at_a_time`:
  `left: None right: Some("deadbeef")`), green after; memory `inject::` 24, bot `backends::` 82,
  `memory_inject::` 15, `job_hold::` 5, `jobs::` 88 green 2026-11-15.

## Claude login from Discord (owner 2026-11-15, gate B)

Report: backend `anvil` → provider `Claude (Subscription)` refused a new thread with `Anvil error:
Agent run error: Failed after 3 attempts with non-retryable error: 'claudeAiOauth.accessToken is
empty'`. Traced, not a cc-api bug: `~/.claude` had no `.credentials.json` at all and
`~/.claude-2` held `accessToken`/`refreshToken` empty with `loginEnded` — both accounts logged
out, so a refresh could not help. The login flow existed only behind the dashboard's 👤 panel;
this adds the Discord path, the proof and the detection. Owner gate B: no auto-retry of the
thread after a login (the owner re-opens it).
- [x] C1 `cc_api::token::read` hands an empty access token on as stale (`expires_at_ms` 0) when a
  refresh token is present, so `access_token()` refreshes instead of the turn dying as a
  non-retryable 401; both tokens empty stays the named error — verify: red first
  (`left: Err("claudeAiOauth.accessToken is empty") right: Ok(Creds { access_token: "",
  refresh_token: "r", expires_at_ms: 0 })`), green after; bot `cc_api::` 50 green 2026-11-15.
- [x] C2 `!login [n|email|dir]` (`dispatch::commands::Commands::login`, `COMMANDS` 28→29 entries):
  no arg = the panel's own relogin pick card, with an account = `login_offer_text` + 🔑
  `relogin:<index>`; the `relogin` verb reads a button's index from the id when the select value
  is empty, so the command owns no flow state — verify:
  `commands::login_command_posts_the_pick_card_then_that_accounts_offer`,
  `commands::login_cards_key_button_starts_that_accounts_login` green 2026-11-15.
- [x] C3 Proof, not trust: `Accounts::probe` (= `usage::trigger_warmup`, real `haiku`/`low` ping)
  runs after a good code and on the card's new 🔄 `check:<id>`; `AccountHooks::probe` returns
  `(bool, String)` for the CLI tail; a failed ping still registers the login and says it is
  unproven — verify: `commands::account_login_check_button_proves_without_a_code`,
  `commands::account_login_reports_a_failed_probe_and_still_registers` green 2026-11-15.
- [x] C4 Detection: `Backends::ping_new_thread` appends `AccountEnv::login_hint` (=
  `account_ui::login_hint`, `needs_login` only) to an error result, so every failed thread open
  (explorer card, message path) names the account and points at `!login` — verify:
  `backends::a_failed_ping_on_a_dead_account_carries_the_login_hint`, and
  `claude_pre_open_ping_forces_the_new_thread_account` asserts an answered ping carries no hint;
  bot `account::` 156, `backends::` 96 green 2026-11-15 (host `SAENGHARNESS_*`/`HARNESS_*`/
  `DEEPSEEK_API_KEY` env scrubbed, [git-hooks-env](git-hooks-env.md): without the scrub the 8
  known env-leak tests fail on this machine).
- [x] C5 S9.21 re-run (real `.dev` config in the worktree): `claude auth login` URL 497 chars, the
  card's 📋 / 🔄 / ✖ all accepted by Discord and read back, the `!login` offer card (🔑
  `relogin:2` on that temp home) posted + read back + deleted, `Accounts::probe` on the
  logged-out dir failed with `output_len=1221` in 1.0 s, 4.1 s total.
- Unverified: a real code paste (consumes a login), a real 🔄 press, a real client click, and the
  owner's first live `!login` in Discord.

## computer_use: agent-desktop ideas on cua-driver (owner 2026-11-15, gate A)

Branch `2026-11-15-224524`, [computer](computer.md). Source studied: `vercel-labs/agent-desktop`
@ `8ffecc1` (`spikes/agent-desktop`). Probes: `spikes/cua/ad_*.py` + the worktree's `scratch/`.
- [x] CU1 Frontmost = highest `z_index` (cua: higher = closer to the front; null = unknown, last);
  `list_windows` front to back — verify: `computer::` test red on the old ascending sort.
  Red: `left: Number(500) right: 18000` (frontmost) and the list in back-to-front order; green
  2026-11-15; S11.174 live: 11 windows, z 13..2 strictly descending.
- [x] CU2 Drop DWM-cloaked and `WS_EX_TOOLWINDOW` windows (agent-desktop `passes_filter`;
  measured: `TextInputHost.exe` cloaked=2 full screen at z=1, Program Manager tool) — verify:
  stub test with an injected probe + live smoke: no listed window is cloaked or tool.
  Red: the cloaked `TextInputHost.exe` listed; the real probe flags `GetShellWindow()` (Program
  Manager) as tool; S11.174: 14 raw -> 11 listed (overlay, cloaked TextInputHost, Program Manager).
- [x] CU3 Capture shows cua's `degraded` (`ax_tree_empty`), `escalation.recommended` and
  `capture_coverage` (Chromium: `browser_chrome` not observable) — verify: stub test.
  Red (no `degraded:` line), green; S11.174 live: Chrome `coverage:` line, cloaked TextInputHost
  `degraded: ax_tree_empty` + `escalation: px`.
- [x] CU4 `capture text=<word>` = `get_window_state query=` (matches + ancestors, indices kept,
  `N of M`) — verify: stub test + live smoke on Character Map.
  Red: `get_window_state` sent without `query`; green; S11.174: `elements=1 of 15`, `[1] Button
  "Select"` only.
- [x] CU5 `launch_app` waits for the new pid's window (cua returns `windows[]`; else polls
  `list_windows pid` up to 10 s) and sticks it as the target — verify: stub test + live smoke.
  Red: `left: "Launched (pid 700)"`; green; S11.174: `launch_app charmap` 0.98 s -> target
  `Character Map` (was Chrome). `running` is no exit signal (`whoami.exe` reports `true`).
- [x] CU6 `wait text=<word>` = `verify_state label_contains` (max 10 s, the driver's cap): found /
  `unknown` (absence never proven) — verify: stub test + live smoke.
  Red: `left: "waited 1.0s"`; green; S11.174: not seen 1.16 s, click by element, seen after 0.5 s.
- [x] CU7 A transport failure of an input action (timeout, server exit) says the action may have
  landed: capture before retrying — verify: stub test.
  Red: `left: "computer: timed out after 600s on tools/call click"`; green (click, type,
  launch_app, focus_app; capture and zoom get no note). Live: not driven (needs a dying driver).

## Antigravity `/browser` + `/goal` prompt alignment (owner 2026-11-15, gate B)

Shipped in `d47314a` + `5f5789a` ([browser](browser.md#browser-agent-prompt-owner-gate-b-2026-11-15), [goal](goal.md), [harness](harness.md#system-prompt)). AG1–AG5 (live-model browser run, real-client card click, S11.15 bsk re-run, re-run of the smokes that only lost their `SAENGHARNESS_BROWSER_FULL` line) cancelled and dropped by the owner 2026-11-16: not run, rows in `smoke-checks.md` keep their earlier dates.
## Sub-agent effort key + rollover cap guard (owner 2026-11-16, gate A)

Branch `2026-11-16-094553`. Owner report: two threads "died" after every `continue`, and the
dashboard's 🧩 sub-agent ⚡ moved the backend's effort. Log: both threads pinned to `.claude-2` at its
7-day cap (`window=seven_day reset_at=1795031999`), every turn a 150 ms rollover against the capped
cc-api ([claude-accounts](claude-accounts.md#incident-2026-11-16-continue-died-in-150-ms-on-two-threads-7-day-cap-read-as-5-hour));
sub ⚡ wrote `[profile_cc_fable] effort`, the key the backend ran on (log 08:45:18 `max`, 08:45:24
`medium`). Gate A: own key + rollover/cap-text fix.
- [x] SE1 `[anvil] sub_agent_effort` (`""` = the profile's own effort) in `RUNTIME_PICKS` (9) +
  `config.example.toml`; `Catalog::sub_agent_effort`; one resolver `profiles::sub_agent_effort`
  — verify: `common/config_profiles::anvil_section_reads_the_sub_agent_effort_pin`,
  `config_picks::every_runtime_pick_is_carried`. Red: `no field sub_agent_effort on type Catalog`;
  green; S11.104 rerun: 8 keys carried, 5.9 s.
- [x] SE2 Dashboard `sub_effort` = `Profiles::set_sub_agent_effort` (default entry removes the
  key; off-ladder refused), screen `⚡` placeholder names the source (`ตั้งแยก` / `ตาม profile`)
  — verify: `profiles::the_sub_agent_effort_is_its_own_key_over_the_shared_profile_effort`,
  `dashboard::sub_agent_screen_is_its_own_message_copied_from_the_backend_once` (sub `high`,
  profile key untouched, backend ⚡ leaves the sub). Red not run on its own (the tests were
  written and the writer added in one pass; the old handler's write to the profile key is the
  08:45 log above); green; S11.25 rerun through Discord: screen `[p, b, high]`, backend
  `[anvil, p, b, low]` on one profile, 74.5 s.
- [x] SE3 Child env: `Backends::agent_env` sends the own level as the picked row's
  `SAENGHARNESS_LLM_EFFORT`, the parent turn keeps the profile's — verify:
  `backends::the_sub_agent_effort_pick_rides_the_picked_profiles_agent_env_only`. Red not run
  on its own (same pass as SE2); green.
- [x] CAP1 `harness_turn` cap guard: a due rollover on a cc-api thread whose pinned account
  `cap_hit` is at its cap spawns nothing, answers `cap_text`, keeps size + `main.json`; WARN
  `harness: rollover deferred` — verify:
  `harness_rollover::a_rollover_on_a_capped_cc_account_spawns_nothing_and_answers_the_cap`,
  `..::a_capped_account_does_not_stop_a_turn_under_the_threshold_or_another_provider`. Red
  proved after green by reverting `harness_turn.rs` alone: the old code spawned the handoff on
  the capped account; green again with the guard.
- [x] CAP2 `CapHit::window` + `cap_text(hit, now)`: `(7 วัน)` / `(5 ชม.)` and the reset date when
  not today; both windows capped = the later reset — verify:
  `claude_run::the_cap_text_names_the_window_and_a_far_reset_date`,
  `claude_main_account::cap_hit_*`. Red = compile error only (`CapHit` had no `window`, the
  test's literal named it); green.
- [x] CAP3 Smoke S11.175 `smoke_harness_rollover_cap` (real `cc_api::routes` on loopback, stub
  upstream, real harness binary, Discord test channel): capped = 0 upstream requests + the cap
  text read back; cleared = the same turn rolls over (2 upstream requests, `size_notice`);
  2.6 s. Not driven: the limit card's buttons (real client click); the live `.claude-2` reset
  (2026-11-22) itself.
- The harness's `reasoning_effort not supported (HTTP 400)` guess on the cc-api's cap: fixed the
  same day (CAP4 below; the cap is a 429 with `retry-after`).
## cc-api: a capped account is a 429, not a 400 (owner 2026-11-16, task 2 of 3)

Branch `2026-11-16-124759`. Follow-up of the incident above: with the cap guard in, a plain turn on
a capped pin still reached the cc-api, whose 400 the harness read as `reasoning_effort not
supported (HTTP 400)` and put above the cap text.
- [x] CAP4 `cc_api::Refusal {message, status, retry_after_secs}`: `gone` = 400
  `invalid_request_error` (lost pin), `capped` = 429 `rate_limit_error` + `retry-after` = seconds
  to the capped window's reset (none when absent or past); both routes answer through it — verify:
  `cc_api::tests::a_refused_account_and_a_dead_upstream_are_reported`,
  `claude_main_account::cc_api_cap_refusal_carries_the_seconds_to_the_reset`. Red: the test asked
  429 + header, the code answered 400 (compile red on the new `Refusal` type first); green.
- [x] CAP5 `common::llm`: `ApiCallError::with_retry_after` clears `is_retryable` when the wait is
  past `QUOTA_WAIT_SECS` (60 s) — the harness's 3 retries (2+4+8 s) and the provider-error
  recovery would otherwise re-send a six-day cap — verify:
  `error::a_long_retry_after_makes_a_rate_limit_final`,
  `llm_stream::a_rate_limit_with_a_long_retry_after_is_not_retried`. Red: `Retry {
  MaxRetriesExceeded, errors: [Api(429, is_retryable: true), Transport, Transport] }` (the mock
  had one scripted reply); green.
- [x] CAP6 Harness: a 429 is never an optional-field guess (the existing `status == Some(400)`
  branch; the test pins it) — verify:
  `agent_loop::a_long_rate_limit_is_neither_a_feature_guess_nor_retried` (one request,
  `host.errors()` empty, `reasoning_effort` kept, `Agent run error: <cap text>`). Red with the
  CAP5 client reverted: the mock ran out of scripted replies on the retry; green.
- [x] CAP7 Smoke S11.175 step 3 (real cc-api routes, request-counting layer, real harness binary,
  Discord read-back): capped plain turn = 1 cc-api request, 0 upstream, no `not supported` line,
  0.5 s. Not driven: a real `.claude-2` at its cap (resets 2026-11-22).
## Dashboard: the reset date of an account at its 7-day cap (owner 2026-11-16, task 3 of 3)

Branch `2026-11-16-124759`. The date lived only in the thread refusal (`cap_text`); the dashboard
📧 line showed `HH:MM/Sun`, which cannot tell this week from next.
- [x] CAP8 One cap resolver: `Accounts::cap_of(dir)` / `account::cap_from_payload(dir, payload)`
  (what `cap_hit` was, minus the pin lookup); `Row.cap: Option<CapHit>` from the same payload read
  as `Row.weekly` / `Row.session`; `CapHit::{window_text, resets_text, note}` (+ `_at(now, tz)`
  twins) are the one wording, and `run::cap_text` reads them too — verify:
  `claude_main_account::every_account_row_names_the_seven_day_cap_with_its_reset_date` (panel
  field, `!account`, 📧 line and `cap_text` against one `CapHit`). Red: `no field cap on Row`,
  `no method note on CapHit`; green.
- [x] CAP9 Renderers: 👤 panel row `⛔ ติด cap 7 วัน · resets HH:MM (YYYY-MM-DD)` above `model:`;
  `!account` row `· ⛔ …`; dashboard 📧 line one `` `label` ⛔ … `` line per capped account over
  `account_dirs()` on the cache-only payload — verify:
  `claude_account::dashboard_line_names_a_capped_account_with_its_reset_date` (fixed UTC+7:
  `⛔ ติด cap 7 วัน · resets 17:00 (2026-10-30)`; same-day reset = clock only; both windows capped
  = the later reset's window; the resolved account gets one ⛔ line, not two). Red: compile on the
  missing field; green.
- [x] CAP10 Smoke S9.18 extended and rerun through the Discord test channel: 📧 field read back
  `` `a@x.com - .claude` ⛔ ติด cap 7 วัน · resets 15:27 (2026-11-22) `` under the resolved spare,
  the 👤 panel row 1 `⛔ ติด cap 5 ชม.` (no stamp in that hook), 7.2 s. Not driven: a real
  client click on 👤.

## Craft tools: no builder, no consent, pinned (owner 2026-11-16, gate A1)

Branch `2026-11-16-154355`. Thread TH14 (`.claude-2`) called `rebuild_start`: craft
0.6.1 spawned its own `claude` (its config: Claude Code, `claude-opus-5-5`, `high`) on `~/.claude`
(the gateway's env allowlist never passed `CLAUDE_CONFIG_DIR`), burnt account 1's 5-hour window
in 4 retries, and sat behind per-project approvals no Discord turn can answer. The install had
picked 0.6.1 as "newest release" (pin was 0.5.0): 0.4.0 to 0.6.1 rewired the builder's account,
consent and approvals in two weeks. Owner: Anvil's craft tools must work on every provider; the
thread's own model builds.
- [x] CR1 Facade hides the builder: `craft::hidden` = `HIDDEN_PREFIXES` (`rebuild_`, `project_`,
  `build_`) + `HIDDEN_TOOLS` (`core_person_ask`, `core_action_approve`); `Gateway::catalog` drops
  them on every load when `label == craft` (cache keeps the server's list; roblox/computer hide
  nothing); `RULE` and the `craft_find` description say so — verify:
  `craft::the_builder_tools_are_hidden_from_find_schema_and_call`. Red: `cannot find function
  hidden in module craft`; green with the rest of `craft::` (23).
- [x] CR2 `--allow-run` default: `config.example.toml` `[craft] command`, `vendored::CRAFT_ARGS`
  (the extracted copy's command), docs/config.md — verify:
  `craft::blank_commands_are_off_and_craft_is_the_shipped_default`,
  `vendored::the_command_formats_match_the_resolver` (red on the 3-flag argv). An installed
  `config.toml` keeps its own `[craft] command` (runtime pick): the owner adds `--allow-run` once
  (`!config` or the file) or blanks the key for the next extraction to rewrite it.
- [x] CR3 Pin only: `PINNED_CRAFT` 0.6.1 (asset `digest` sha), `cargo xtask install` drops
  `craft_latest` / `tag_version` / the release API and builds with `SAENGHARNESS_VENDOR_CRAFT=` blank
  (`pinned_build_env`); xtask loses `reqwest`, `sha2`, `zip` — verify:
  `install::the_build_env_clears_the_latest_mode_var`, xtask install:: 23, bot vendored 30.
- [x] CR4 Smoke S11.118 rerun on the real extracted 0.6.1: 323 served, 285 shown, 38 hidden,
  `rebuild_start` unknown, argv has `--allow-run`, open + triage as before; 0.2 s. `craft_cli` 4.
- Not done, by design: passing the thread's `CLAUDE_CONFIG_DIR` to craft (1a) and
  `project_approvals_set` for `F:\Slotbound Web` — moot with the builder hidden. Unverified: a
  real Anvil turn rebuilding from craft evidence end to end (S9.14 covers the tool path).
