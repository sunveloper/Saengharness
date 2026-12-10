# Done log

Fully ticked sections of the open-work page, moved verbatim (history: task ids, verify commands,
measured numbers). Current behavior lives in the feature docs; this page is for "when/how was X
verified". Older sections are closed; the live list is the root [TODO.md](../TODO.md) and the 2026-10/11 block is
[done-log-2026-11](done-log-2026-11.md). Append a section here when its last box is ticked; never
edit old entries except to correct a fact.

## Sub-agent progress cards (owner, step 5, 2026-10-29, gate A: harness only)
Every harness `agent` run gets its own ⏳ card; at its end the card goes and one line posts
(done or the error). [progress](progress.md#sub-agent-cards).
- [x] SA1 harness `--events-file` + parent `agent_exit` line — verify: `tools_agents headless
  tools_exec` 81 passed (2 new: events file copy, exit line `code 3`)
- [x] SA2 bot `live_progress::sub_agents` (scan/plan/loop) wired in `jobs.rs` — verify:
  `live_progress_sub_agents` 6 passed; mutation (plan `since`, exit 0) turns 4 red; smoke S11.8
  live 4.3 s (events file ends `agent_exit` code 0, scan = Done)
- [x] SA3 harness coverage gate (`cli.rs`, `events.rs`, `tools/agents.rs`, staged so gated) —
  verify: `headless tools_agents` 48 passed (+10: bad cwd file, stdin error, events file,
  host line, save failure, `cli::main`, human-mode events, home default dir, profile offer,
  real child spawn + send_message); llvm-cov lines/regions/fns: cli 88.5/89.2/85.7, events
  100/98.4/100, agents 93.4/92.8/83.3
- [x] SA4 claude Agent-tool cards (step 5 gate C, 2026-10-30): `ClaudeTasks` + `Source` in
  `sub_agents.rs`, `jobs.rs` spawns it for `Parser::Claude` — verify: `live_progress_sub_agents`
  9 passed (+3); mutation (child lines matched to any task) red `B's card reads only B's lines`;
  smoke S11.29 17.9 s (2 cards at 6.1 s, both deleted, 2 ✅ lines)

## dashboard — sub-agent screen (owner, 2026-10-27, gate A)
The 🧩 select leaves the backend message for its own message: shown on backend `harness` only,
the picker's three steps (provider / model / effort) for the sub-agent profile, defaults copied
from the backend's profile when the screen opens and frozen against later backend changes.
- [x] D1 `sub_agent_message_id` (migration) + `sub_agent_screen()`/`paint_sub_agent()`/
  `drop_stored()` + `sub_provider`/`sub_model`/`sub_effort` handlers; 🧩 row off
  `backend_components()`; `Profiles::{sub_agent_resolved, snapshot_sub_agent,
  set_sub_agent_provider}` — verify: `dashboard::` 65 tests ok (2 new sub-agent tests green,
  backend message = 3 selects for harness), `cargo test -p bot --test all` 2519 passed / 1
  pre-existing failure (`profiles::repair_...` expects no `agy` pair, red on main too)
- [x] D2 live read-back of the new message — verify: S9.17 smoke posts the screen and reads its
  selects back from Discord (36.5 s, `[p, b]` / `[p, a, high]`, S9.17 re-dated 2026-10-27)

## browser — real-Chrome sub-agent over CDP (owner, 2026-10-27, gate A)
Antigravity `/browser` (chrome-devtools-mcp autoConnect) in Rust, no Node; design in
[docs/browser.md](browser.md). One `browser` tool (action enum), only for agent `browser`.
- [x] B1 `tools/browser.rs::active_port_ws_url` DevToolsActivePort -> `ws://127.0.0.1:<port><path>`
  — verify: `tools_browser` 4 tests ok (good, CRLF/blank, bad port, missing/relative path)
- [x] B2 CDP client (`tokio-tungstenite`): id-matched replies, events skipped, flat sessions —
  verify: `tools_browser` fake-ws tests ok (echo, CDP error, silent timeout, stuck handshake)
- [x] B3 snapshot: `Accessibility.getFullAXTree` -> `uid=<n> role "name"` lines + uid map —
  verify: fixture JSON test ok (ignored/blank-name/no-backend nodes)
- [x] B4 `browser` tool: args (strict keys) + actions pages/open/navigate/snapshot/click/type/
  press/eval/screenshot — verify: fake-server flow test ok (all 9 actions wired, 7 CDP methods asserted)
- [x] B5 domain allowlist (owner, 2026-10-27): navigate/open outside the list refused — verify:
  allow/deny/subdomain/file/empty tests ok; the denied url never reaches CDP
- [x] B6 agent `browser` (tool only there) + `!browser <task>` -> `agent {agent}` call — verify:
  `all_for(base3)` has no `browser`, `all_for(browser)` has it; the `agent` arg lands in the child's `--agent`
- [x] B7 live smoke `tests/smoke_browser.rs` on real Chrome — verify: open example.com,
  snapshot, click, screenshot ok on headless Chrome (2.8 s; S11.11)
- [x] B8 docs/browser.md + README row + docs/harness.md + config.example.toml — verify: files
  updated in the same change (browser.md rewritten, dispatch.md, config.md, smoke-checks S11.11)
- [x] B9 bsk install (PLAN.md 4b, owner gate C 2026-10-30): pin 0.4.0 + sha256, `!browser install`
  + `browser_setup install` -> owner ✅ card, `[browser] bsk_daemon` supervisor — verify: sha gate
  test red with the check removed (`Ok(Installed {..})`), jobs card test red with the post removed;
  bot `bsk_setup`/`commands::b*`/`jobs::a_bsk`/`harness_rollover::a_bsk` 25 ok, harness
  `browser_setup*` 2 ok, common `browser_status` 9 ok; smoke S11.27 7.5 s, S11.19 re-run ok

## cc-api — Claude Code account behind a local OpenAI-compatible API (2026-10-26)
Based on OmniRoute `6874a5c4`; design + evidence in [docs/cc-api.md](cc-api.md). Owner-approved
option A: full port, disguise included.
- [x] C1 `cc_api/cch.rs` xxHash64 + CCH signing — verify: `cargo test -p bot --lib cc_api::cch`
  ok; golden vectors from `xxhash-wasm` `h64Raw` (seed 0 and the CLI seed `0x6e52736ac806831e`)
- [x] C2 `cc_api/identity.rs` claude-cli identity (versions, sentinel, shape-derived betas,
  session/device/account ids, tool-name cloak) — verify: `cc_api::identity` 6 tests ok
- [x] C3 `cc_api/request.rs` OpenAI → Anthropic body in CLI field order + signed — verify:
  `cc_api::request` 4 tests ok (order, tool round-trip, images, rejected bodies)
- [x] C4 `cc_api/stream.rs` Anthropic SSE → OpenAI chunks + one-shot completion — verify:
  `cc_api::stream` 7 tests ok (text, tool args, stop map, split event, split UTF-8, error chunk)
- [x] C5 `cc_api/token.rs` credentials read/expiry/refresh/write-back — verify:
  `cc_api::token` 5 tests ok
- [x] C6 routes + guard + token cache + upstream call on the memory-API socket, wiring behind
  `[saengharness] claude_code_api` — verify: `cc_api::tests` 3 handler tests against a stub upstream
  (stream, one-shot, 403/401/`/v1/models`); `cargo check --test all` ok
- [x] C7 docs + README row + `[provider_cc]`/`[profile_cc]` example — verify:
  `docs/cc-api.md`, README `[cc-api]` row, `config.example.toml`
- [x] C8 live smoke against the real endpoint — verify: `smoke_cc_api` passed in 2.94 s on
  `C:\Users\Sun\.claude`: streamed tool call `get_weather {"city": "Paris"}` (caller name
  restored through the cloak), second turn answered "The current weather in Paris is 18°C and
  clear."; `GET /v1/models` 200

## Phase 0
- [x] P0.1 rustup stable msvc + clippy + rustfmt — verify: `cargo -V` = 1.99.1
- [x] P0.2 VCTools workload in Build Tools 2026 — verify: vswhere `-requires VC.Tools.x86.x64`;
  rusqlite `bundled` builds — vswhere lists 2019 + 18 BuildTools; rusqlite 0.37 bundled:
  sqlite 3.50.2, fts5=1, trigram ok; installer exit 3010 (reboot pending, not blocking)
- [x] P0.3 git init, `.gitignore`, docs scaffold — verify: `git status` shows no ignored path
  — `git status --porcelain` lists only the 4 new docs; check-ignore covers config.toml,
  config.local.toml, `*.db*`, target/, dist/, .dev/, spikes/, .wt/
- [x] P0.4 workspace skeleton (root bin, crates, xtask, toolchain pin) — verify: `cargo build`
  — 11.57 s cold, `saengharness --version` = `saengharness 0.1.0`; fmt + clippy `-D warnings` clean
- [x] S1 claude `--resume` across cwd + stream-json fixture — PASS, claude 2.1.302; resume by
  id from any cwd appends to the original slug; turn cost = delta of cumulative `total_cost_usd`
- [x] S2 agy two turns with `--conversation` + transcript fields + fixtures — PASS, agy 1.3.5;
  usage cumulative in `result`, read `transcript_full.jsonl`, idle kill > 240 s ([spikes](spikes.md))
- [x] S3 FTS5 trigram, `LIKE` fallback < 3 chars, WAL + `busy_timeout` concurrent writers —
  PASS, SQLite 3.53.2; trigram 16/16, LIKE 9/10 (`äö`: ASCII-only fold, expected); IMMEDIATE
  7/7 runs, NORMAL median 49,057 rows/s; DEFERRED read-then-write fails instantly (ext 5/517),
  so store opens with `TransactionBehavior::Immediate`
- [x] S4 ICU4X Thai segmentation retrieval, top-3 >= 19/20, exe size delta — PASS 20/20@3
  fused (LSTM, AND, RRF k=60); +908 distractors 19/20; `new_lstm` +394,240 B
- [x] S5 observer lockdown flags, 10 haiku calls cost/latency; no foreign hook on the host —
  PASS; locked init empty, median 1814 ms, mean $0.000355/call
- [x] S6 tree-sitter-python symbol extraction (codegraph), >= 99% name+kind+line match against the reference extractor — PASS,
  tree-sitter 0.27.1 + tree-sitter-python 0.25.0; 100% on `*.py` 2193/2193,
  tests+scripts 3882/3882, stdlib 52,666/52,666; fixtures 75/76 (recall 100%, extra symbol
  intended); exe +753,152 B
- [x] S7 ConPTY: Ctrl+C stops `ping -t` < 1 s; Thai combining marks render exact — PASS,
  portable-pty 0.9.0 + vt100 0.18.1; worst Ctrl+C 30 ms after clearing the inherited
  Ctrl+C-ignore flag; Thai text exact, cursor columns need the host-width remap; job must hold
  shell + PTY host; close bounded at 5 s

## M1 common + xtask
Parallel branches `m1/<name>` in worktrees `.wt/<name>` (gitignored), merged into `main`.
- [x] M1.1 `common` module stubs, `.wt/` ignored — verify: `cargo build`
- [x] M1.2 config + paths + store (branch `m1/config`): layered TOML loader (`[section] key` =
  `SECTION_KEY`), env > `config.local.toml` > `config.toml` > default, typed getters, embedded
  config + restore/repair, old-prefix aliases (files only, never env) warned once,
  `saengharness config migrate`; data dir; SQLite WAL + `schema_version` migrations — verify: config + store tests — 79 tests (common 75,
  `tests/config_cli.rs` 4); merged
- [x] M1.3 process (branch `m1/process`): `Program`, spawn without console, Job Object,
  Win32 tree kill, instance lock — verify: process + spawn/kill tests —
  37 tests; merged
- [x] M1.4 log + redact + error_webhook v4 (branch `m1/log`) — verify: log, redact and webhook tests — 46 tests; merged
- [x] M1.5 llm (branch `m1/llm`): OpenAI-compatible streaming client, tool-call assembly,
  retry, runaway guards — verify: mock-server tests — 132 tests; merged
- [x] M1.6 xtask (branch `m1/xtask`): `test`, `changes`, `check-runtime` — verify: unit tests;
  the guard exits 0 on the repo after merge — 34 tests;
  merged; on main: check-runtime ok (32 files)
- [x] M1.7 merge, wire `src/main.rs`, README rows — verify:
  `cargo xtask test --all` once — boot wiring (`log::capture` /
  `replay`, redactor from env + file values, error webhook) + `tests/boot.rs`;
  `test --all` 329 passed / 0 failed / 0 ignored, tests 3.68 s, wall 5.8 s; no M1 live check
  (plan); pushed to `origin`

## M2 Discord core
Branches `m2/<name>` in `.wt/<name>`, merged into `main`; deleted 2026-10-21, the rest of
M2 lands on `main` only.
Owner before the first live run: test channel id (given 2026-10-21) and
`config.toml` copied into the repo root and `.dev\` ([smoke-checks](smoke-checks.md#m2) preconditions).
Root `config.toml` written 2026-10-21 from `config.example.toml` with `"required"` in
`DISCORD_BOT_TOKEN`, `DISCORD_CHANNEL_ID`, `DISCORD_OWNER_ID`, `[saengharness]
error_webhook_url`; filled and copied to `.dev\` 2026-10-21 (`grep -c '"required"'` = 0 in
both). Both name the test channel, not the hosting bot's (env `DISCORD_CHANNEL_ID` in its
sessions), so the old test-bot guard refused. Owner chose B (2026-10-21): the test channel is
the bot's own and the guard protects the hosting bot's channel instead (M2.8).
- [x] M2.1 `crates/bot` skeleton: twilight gateway/http/model deps, module stubs,
  `state.rs` (in-memory bot state, architecture Open 39) — verify: `cargo build`; check-runtime
  ok — twilight 0.17.1 gateway/http/model/cache-inmemory, default features
  (rustls-platform-verifier, zstd); 10 stubs; `cargo build` 23.1 s; clippy `-D warnings` + fmt
  clean; check-runtime ok 42 files
- [x] M2.2 `out` (branch `m2/out`): one send/edit path — redact every send/edit incl. embeds and
  attached text, chunk ≤1900, never the ephemeral flag; edit queue (latest-wins, 1.0 s per
  message, 0.25 s global, 25 tries); SQLite outbox (backoff 5/15/30/60/120/300 s) — verify: tests
  — [out](out.md); 52 bot tests (lib 6, `edit_queue` 22, `edit_queue_ordering` 5, `out` 9,
  `outbox` 10), 5 mutations seen red; check-runtime violations 3 (`twilight_http` outside `out`)
  and 4 (`EPHEMERAL`, the no-ephemeral rule); check-runtime ok 44 files;
  clippy `-D warnings` + fmt clean; `Twilight` unverified until the M2.7 live run
- [x] M2.3 router + cards + guard (branch `m2/router`): component ids `saengharness:*`, own cards by
  message id, own channel + threads only (multi-machine), owner-only ✖ delete button, ActionCard,
  ask UI — verify: tests, `ask_ui_submit_disable_lands_after_pending` (left from M2.2)
  — [router](router.md); 94 bot tests (lib 6, `action_card` 8, `ask_block_strip` 5, `cards`
  5, `delete_button` 9, `edit_queue` 22, `edit_queue_ordering` 6, `out` 9, `outbox` 10, `router`
  14), 6 router mutations seen red; check-runtime ok 44 files; clippy
  `-D warnings` + fmt clean; cards, ✖ and clicks
  unverified until the M2.7 live run
- [x] M2.4 dispatch (branch `m2/dispatch`): `!command` parse, shorthand, fuzzy match, bare folder
  path bind, `retired.rs` (backends + `!research` texts), `!help` from an
  embedded asset — verify: dispatch tests — done:
  [dispatch](dispatch.md); 73 tests (retired 9, help 6, dispatch 26, sequence_matcher 9,
  state 2, dispatcher 21), 59 mutations seen red; merged after lifecycle (fake `threads` of the
  dispatch side renamed `opened_threads`), bot tests all pass; check-runtime ok 45 files;
  clippy `-D warnings` + fmt clean; ticks at M2.7 live L2.2–L2.4; `Twilight` thread open unverified until M2.7
- [x] M2.5 dashboard + thread naming + attachments (branch `m2/dashboard`): "Saengharness Control
  Panel — {host}" embed + select edited in place; thread name `[title][Display][sessionId]`
  ≤100 chars; attachments inline ≤4000/file, ≤12000 total, pdf/xlsx/docx/pptx to Markdown, binary
  ≤25 MB — verify: tests, `closable_close_drops_pending_edit`
  (left from M2.2) — done: [dashboard](dashboard.md); `bot::dashboard` (SQLite `dashboard`
  table = `bot::MIGRATIONS` step 4, router kind `main_dashboard`), `bot::thread_naming`,
  `bot::attachments` (+ `attachments/markdown.rs`); thread_naming 23 (10/10 mutations red),
  dashboard 17 + `closable_close_drops_pending_edit` (15/15 red), attachments 36 (46/46 red);
  merged after M2.4/M2.6 (fake union: `renames`, `missing`, `lookups` beside `opened_threads`;
  dashboard `Wire` delegates main's 6 new `Discord` methods); `cargo test -p bot` 278 passed;
  check-runtime ok 47 files; clippy `-D warnings` + fmt clean; namer, `Incoming.title` and boot wiring in
  M2.7; embed, rows, popups unverified until the live run
- [x] M2.6 lifecycle (branch `m2/lifecycle`): instance lock + breakaway restart (new instance
  waits for the old pid), start purge (own channel, skipped after a restart ≤600 s), thread idle
  delete (3 days; boot, every 24 h, each new thread), console watchdog 0.15 s, requireAdministrator
  in release only, `.dev\` data dir + test-bot start task with a scrubbed env (Open 37), diag
  log/job — verify: lifecycle, lock/purge tests;
  — done: [lifecycle](lifecycle.md); lifecycle 28 passed, xtask 38 passed (`test_bot` 3),
  27 mutations seen red; `tests/boot.rs` made hermetic (env cleared to `KEEP`, token + channel
  `""`: exits at `NoToken`, passes with a fake `DISCORD_BOT_TOKEN` in the parent env); bot,
  saengharness, xtask tests all pass; check-runtime ok 44 files; clippy
  `-D warnings` + fmt clean; release build 1m 33s,
  exe not run; moved: diag log/job and the dashboard restart button cases to M2.7,
  the bot-core queue follow-up ticks to M3; boot, purge, idle delete and restart
  unverified until the M2.7 live run;
  left from M2.2: boot opens the bot DB with `bot::MIGRATIONS`, builds `Twilight` + `Out`, spawns
  `Outbox::run_loop` (the `on_ready` half); `DISCORD_EDIT_QUEUE_INTERVAL_S`,
  `DISCORD_EDIT_QUEUE_GLOBAL_INTERVAL_S`, `DISCORD_EDIT_HTTP_TIMEOUT_S` into `Timing` +
  `config.example.toml` ([out](out.md#open)); left from M2.3: `Cards::new` on the bot DB,
  `Router::new(.., DISCORD_CHANNEL_ID, DISCORD_OWNER_ID, ..)` fed by `Click::from_interaction`, a
  `Turn` consumer, `Out::with_reply_delete_button` from `SAENGHARNESS_REPLY_DELETE_BUTTON`
  (`reply_delete_button = ""` under `[saengharness]` A→Z, explained in `docs/config.md`)
  ([router](router.md#open))
- [x] M2.7 merge, own-channel test before the first live run, README rows,
  diag log/job (from M2.6), dashboard restart button
  — verify: `cargo xtask test --all` once; live gate L2.1–L2.7
  — partial: `saengharness diag log` built (`common::log::read`; log_read 5, diag_cli 2; 6
  mutations seen red, 1 more did not compile); `diag job` moved to M3 (needs per-job logs);
  dispatch wired (`Bot::on_message`, thread parent memo, turn pump, `Job` drain until M3;
  lifecycle 33 = 5 new, red first; 2 memo mutations seen red; `Twilight::thread_parent`
  unverified until the live run); own-channel test
  (a foreign channel and its threads get no Discord write, lifecycle 34; 3 mutations seen
  red: place filter, router ownership, THREAD_CREATE parent; the dashboard's `send 7` joined
  it in the dashboard commit); thread names wired (`thread_naming::format_thread_name` with
  `SAENGHARNESS_BACKEND`, upload title from `attachments::title_fallback`; lifecycle 36 = 2 new +
  2 changed, red first with the predicted names; 3 mutations seen red); dashboard at boot +
  🔁 restart (`Bot::assemble` builds it with `DISCORD_CHANNEL_ID`, `update()` after the start
  purge, 🔁 = `restart_now(false, None, "dashboard")`, no marker; lifecycle 39 = 3 new + 2
  changed, red first: no `Spawn`, private `host_name`, 4-argument `assemble`; 7 mutations seen
  red); embed, popups and the restart unverified until live L2.1 and L2.7; `cargo xtask test --all` once: 623 passed, 0 failed, wall
  46.7 s; live gate run 1 (2026-10-21): L2.2–L2.4 pass; L2.1 📖 `embed at index 0 is invalid` fixed
  in `out::fit_embeds` (out 10 = 1 new, red first, 2 mutations seen red), then (owner: split,
  never cut) 📖 sends the whole help in 3 popups via `out::embed_parts` (out lib 7 = 1 new, red
  first E0425, 4 mutations seen red; dashboard
  `help_click_posts_the_whole_usage_split_into_closable_popups` red first `4000` vs `9999`, 1
  mutation seen red; `fit_embeds` stays the last guard, now with a warn); L2.7 Windows Terminal window fixed in
  `lifecycle::successor_flags` (no `DETACHED_PROCESS`; lifecycle 40 = 1 new, red first
  `0x8000208` vs `0x8000200`, 1 mutation seen red); L2.5/L2.6 rows got concrete steps; live gate run 2 (2026-10-21):
  L2.1, L2.5–L2.7 pass, so L2.1–L2.7 all pass; close (2026-10-22): `cargo xtask test --all` once: 628 passed, 0 failed, wall 11.8 s
- [x] M2.8 test channel = the bot's own (owner choice B, 2026-10-21): `xtask test-bot` refuses
  env `DISCORD_CHANNEL_ID` (the hosting bot's channel), no longer the repo-root config's — verify:
  red test first; `cargo test -p xtask test_bot` — red: the root-config case got `is the main
  channel (as in <root>\config.toml)`; green: 7 passed; hosting check off:
  `the_hosting_bots_channel_is_refused` red, `unwrap_err()` on an `Ok` value; clippy `-D
  warnings` + fmt clean; real `--dry-run` from a hosting-bot session (env channel set): `would
  run: …`, exit 0.
- [x] M1.8 architecture `## Open` gets: exe-bytes name scan deferred (allowlisted literals
  compile in); test bot starts with a scrubbed env (the hosting bot exports `DISCORD_CHANNEL_ID`,
  `DISCORD_OWNER_ID`, API keys and ~90 of its own prefixed vars into
  every child); `config migrate` obsolete-key report; in-memory bot state lives in
  M2 `crates/bot`; spawn flags (not design 6.3): agent runs (claude, agy, harness,
  repo tests, bash) use flags 0 and inherit the bot's one hidden console, helpers (git, schtasks,
  explorer, short claude calls) use `CREATE_NO_WINDOW`, which covers only the direct child;
  Windows Terminal is the default terminal here
  (`HKCU\Console\%%Startup`), so a console launch opens a WT tab `SW_HIDE` cannot hide and M9
  deploy must start the bot hidden (`conhost.exe --headless` or a `CREATE_NO_WINDOW` relaunch;
  unverified) — verify: present in architecture.md — Open 23, 24, 36–39

## M3 claude + agy

Owner choice A (2026-10-22): wave 1 runs one sub agent per task in its own worktree
`.wt/m3-<name>` on local branch `m3/<name>` off `m3/base`; the lead merges each into `m3/base`,
deletes the branch, never pushes them; `main` gets one uncommitted squash at the end. Only the lead
edits `crates/bot/src/lib.rs`, `crates/bot/src/claude.rs`, `MIGRATIONS`, `README.md`, `TODO.md`,
`docs/architecture.md`.

- [x] M3.1 skeleton: one stub module per wave-1 owner in `crates/bot/src` (`backends`, `runner`,
  `kill_job`, `watch`, `repetition`, `job_phase`, `model_resolve`, `model_pick`, `agy`,
  `live_progress`, `bg_check`, `clear`, `ctx`, `mcp_subagent`, `hooks`, `session`, `claude::{stream,
  run, rollover, profile, account, account_ui, usage, session_limit}`) — verify: `cargo check -p bot`
  ok
- [x] M3.2 runner (`m3/runner`): CLI subprocess runner, finish detector (60 s grace kill),
  multiline-arg spill, degenerate tail; `kill_job` (`!kill` keeps a finished
  answer) — verify: tests red first — merged `m3/base`; `runner` 17 + `kill_job` 19 = 36 passed
- [x] M3.3 watchdog (`m3/watch`): `progress_watch`, `repetition`, `job_phase` —
  verify: tests red first — `watch` 41, `watch_partial` 4, `watch_recover` 3,
  `repetition` 14, `job_phase` 15 = 77 passed
- [x] M3.4 claude core (`m3/claude`): claude parsers + run argv/env/ping probe,
  `rollover`, `claude_profile`, `model_resolve`, `model_pick`; fixture
  `tests/fixtures/claude/stream_tool_use.jsonl` — verify: tests
  red first — `claude_stream` 34, `claude_run` 48, `rollover` 27, `claude_profile` 13,
  `model_resolve` 12, `model_pick` 11 = 145 passed; `model_resolve` never seen red
- [x] M3.5 claude accounts (`m3/accounts`): `claude_account` (5h guard,
  `main_session_max_pct`; one `new_thread_account_text`), `claude_account_ui`,
  `claude_usage`, `session_limit` — verify: tests red first; renderer-agreement test — `claude_account`
  26, `claude_main_account` 28 (incl. `renderers_agree_on_the_effective_account_when_stored_differs`), `claude_usage` 17, `claude_warmup` 19,
  `session_limit` 41, `usage_dashboard` 21 = 152 passed; `usage_dashboard` pulled in from M8 (owner OK open)
- [x] M3.6 agy (`m3/agy`): `agy_profile`, `agy_watch`, agy parsers + argv;
  fixtures `tests/fixtures/agy/*` — verify: tests red first; usage = DONE sum —
  `agy_profile` 13, `agy_run` 13, `agy_stream` 13, `agy_turn` 12, `agy_watch` 13 = 64 passed
- [x] M3.7 progress UI (`m3/progress`): `live_progress`, `bg_check`, `clear` — verify:
  tests red first —
  `live_progress_*` 30, `progress_*` 23, `bg_check` 9, `clear` 6 = 68 passed
- [x] M3.8 ctx + MCP + hooks (`m3/ctx`): `ctx_sandbox` + ctx tools, `saengharness ctx
  run|file|search`, `hook ctx`, `mcp subagent`, `--settings`/`--mcp-config` JSON — verify: tests red first; `saengharness ctx run -- <cmd>` exit codes — `ctx_hook` 5, `ctx_sandbox` 14,
  `ctx_store` 12, `mcp_subagent` 11 = 42 passed + bin `tests/ctx_cli.rs` 16; `hook rule`/`read-gate` stubs (M5)
- [x] M3.9 session store (`m3/session`): `session` — verify: tests red first — owner gate A (2026-10-22): transcript + pending are `bot::MIGRATIONS`
  tables; `session` 21, `session_pending` 3, `session_prompt` 7, `session_rules` 10, `session_transcript`
  13, `local_ctx_profile` 7 = 61 passed; 3 local-ctx tests never seen red
- [x] M3.10 wave 2 wiring: `backends.rs` `run_backend`, ping in a temp session on the new thread's
  account, prompt order a–m, old threads + `--resume`, dispatch `Job` into the runner, `!model
  !account !usage !kill !progress !clear`, payload in every thread — verify: lifecycle/dispatch
  tests red first; one renderer-agreement test per UI fact — done via a–d below
- [x] M3.5b accounts: keep main when no
  spare fits, one account resolver, 5h bar; calmer usage fetch, forced manual refresh, no duplicate
  switch messages — verify: touched account/usage tests red first; claude_main_account 35,
  claude_usage 20, usage_dashboard 23, model_resolve 12, claude_profile 13; live 5h bar + clean
  switch unverified
- [x] M3.5c accounts: warmup pings every
  profile once per account (token identity, shared back-off); labels `{email} - {folder}`, clone
  borrows the peer email — verify: label tests red first (`left: "a@x.com"`); claude_warmup 23,
  claude_account 27, claude_main_account 35, claude_usage 20, commands 24; clippy clean; masked
  dashboard line + `Claude Profiles` button left out (no main-dashboard account field yet)
- [x] M3.10a `backends.rs` `Backends::run` (claude + agy), production `TurnEnv`, ping, prompt order
  — verify: `tests/backends.rs` 16 (13 seen red by mutation); prompt steps a–m from M4–M6 skipped;
  `CLAUDE_COMMAND` added to `config.example.toml`
- [x] M3.10b `jobs.rs` consumer (`RunBackend`), recovery + live-card sweep at boot, auto-follow-up
  — verify: `tests/jobs.rs` 23 (red by mutation, code came first), `tests/lifecycle.rs` 42 (new
  ones red as E0425/E0599); `lifecycle::run_with(.., Wiring)`
- [x] M3.10d glue: `src/main.rs` builds `Backends` + `Commands`, guard/warmup loops, `JobControl`
  stubs (`clear_reset`, `usage_report`, `mute_carryover`), 💀 on the ⏳ card — verify:
  `lifecycle::wiring::build`; jobs 29, session 22, agy_profile 14, wiring 1, lifecycle 42 pass;
  `clear::CARRYOVER_SCHEMA` appended to MIGRATIONS; blank `AGY_MODEL` = `Gemini 3.7 Flash (High)`;
  `usage_report` None. Not wired: SessionLimit
  card (LimitDeps; wired 2026-10-24: `claude/limit_live.rs`, jobs hook, smoke S9.29), usage dashboard channel, guard repaint (logs only), memory `end_channel`
  + ChangeRepo on `!clear` (M4). Known: `wiring::build` migrates bot.db before the instance lock
  (idempotent; a second instance then exits AlreadyRunning)
- [x] M3.10c commands `!model !account !usage !kill !progress !clear !continue` + router arms
  — verify: `tests/commands.rs` 21 (one real red: `!clear carryover` read the arg, not the
  message); renderer agreement for account + model; `!usagedash post` logged only (M8); account
  add/relogin/remove ack only; 💀 not on the ⏳ card yet
- [x] M3.10e new-thread priming + language anchor + pre-open ping — verify: `jobs.rs` primes once (`clear::new_thread_priming_text`),
  first turn ends with `reply_language_directive`; ping on `effective_dir`; jobs 33, backends 18,
  dispatch 26, commands 24, session_rules 10 pass
- [x] M3.10f live-gate fixes (L3.1/L3.2 "nothing happens", L3 `!account` panic) — `!backend <key>`
  built early (M3 part; `!<key>` shorthand + fuzzy done in M5.14); namer + dashboard panel read the
  channel's stored backend (`SessionStore::get_backend`), not the boot constant; usage fetch
  `block_in_place` on a runtime worker (tokio `rt-multi-thread`) — verify: red seen (no reply /
  `claude` vs `gemini`; dashboard `LlamaVariant`; `Cannot start a runtime from within a runtime`),
  then commands 27, lifecycle 44, dispatcher 21, jobs 33, backends 18, claude_usage 21 pass; clippy clean
- [x] M3.10g L3.7 `!clear` kept old context: `/clear` now invalidates the session id (`run_on`) —
  verify: red seen (`/clear must invalidate the session id`), then backends 19 pass
- [x] M3.10h agent logging pass (owner option A: entry points + decisions/fallbacks/silent skips,
  convention in `docs/logging.md`) over bot + common, `## Log lines` per feature doc;
  `saengharness diag job|thread|feature` — verify: diag_cli 5, log_read 13 pass; clippy `-D warnings`
  clean; `cargo xtask test --all` 1419 passed, 0 failed; ctx/hook/mcp subprocesses have no log
  subscriber yet (lines inert)
- [x] M3.10i L3 gate fixes: (1) embed `assets/prompts/backend_rules.md` (owner option A) so new-thread
  priming + `!clear` re-prime run; (2) blank `AGY_MODEL` = no `--model` (stale `Gemini 3.7 Flash (High)`
  rejected by agy: `invalid model selection`) — verify: red seen (`unresolved import BACKEND_RULES`),
  then session_rules 11, help 6, wiring 1, model_resolve 12, agy_profile 14 pass
- [x] M3.11 close: reviewer pass, README row, `cargo xtask test --all` once, live gate L3.1–L3.8 — verify: all exit 0; owner live
  checks — 2026-10-22: owner passed L3.1–L3.8; test-bot log probe: 0 ERROR since the last build
  (13:45 `usage.rs:87` nested-runtime panic predates the `block_in_place` build), 1 WARN
  (`transcript: append skipped` after owner `!kill`, expected), `/clear` logs `claude: session
  invalidated`; fixed 29 `tracing` calls whose `message` field replaced the event text (now
  `message_id`, guard `crates/bot/tests/log_fields.rs`, red seen with 29 sites); `cargo xtask test
  --all` 1422 passed, 0 failed; fmt + clippy clean

## M4 memory

Owner (2026-10-22): delegate to sub agents. Same layout as M3 choice A: one sub agent per wave
task in worktree `.wt/m4-<name>` on local branch `m4/<name>` off `main`; the agent commits there
(no trailer), never pushes; the lead merges into `main`, runs the merged tests, pushes, deletes
the branch. Only the lead edits `crates/{bot,memory,common}/src/lib.rs`, `MIGRATIONS`,
`README.md`, `TODO.md`,
`docs/architecture.md`. Each module owns its tables (prefixed by module when a name could clash)
and a `SCHEMA` const; the lead appends it to `memory::MIGRATIONS`. Lead merge gotcha: on a `Cargo.lock` conflict take `HEAD` (main) and let cargo add the new packages; `--theirs` re-resolved `icu_segmenter` to 2.4.0 and `store_search::icu_version_matches_lockfile_and_is_stored` went red.

- [x] M4.1 skeleton: stubs `memory::{store, search, observer, curated, experience, continuity}`,
  `common::{codegraph, ngram, repo_identity}`, empty `memory::MIGRATIONS` — verify: `cargo check
  -p memory -p common` ok
- [x] M4.2 store + search (`m4/store`): schema sessions/observations/summaries/user_prompts/
  tool_uses/obs_files, CRUD, memory session id + project key, caps, privacy strip; FTS5 unicode61
  + trigram + word shadow, ICU4X Thai (S4), RRF k=60, LIKE < 3 chars — verify: search cases
  + S4 Thai set top-3 >= 19/20, red first — done: 34 tests (Thai set incl.), red E0432 then 4 strip_tags fails; `tests/migrations.rs` guards all SCHEMA steps together; wave 2 calls `search::ensure_segmenter_version` once after open
- [x] M4.3 observer core (`m4/observer`): `code.json` + `prompts.ts`, XML
  observation/summary/skip_summary parse, malformed -> ask once then drop, chain haiku (S5.1 argv)
  -> DeepSeek -> z.ai, pause 5 min / 15 min auth — verify: parse + chain tests red first — done `56db951`: 77 tests (parse 27, classify 8, prompts 22, chain 16, claude 4), red E0432; one-shot calls, no per-turn batching/history (open for M4.12 gate)
- [x] M4.4 curated (`m4/curated`): `memory` user/repo entries, render verbatim, limits
  2200/1375, `SAENGHARNESS_MEMORY` marker (batch, old_text, 35 patterns over 65,536 chars),
  `memory_pending` + approval — verify: tests red first — done: 36 tests (curated 32 + curated_vectors 4), red E0432; hooks wiring in M4.11
- [x] M4.5 codegraph (`m4/codegraph`): `codegraph` + `codegraph_parse` + `ngram` in
  `common`, tree-sitter (S6), caps, repo map 2000 chars, outline/unfold, caller findings — verify:
  tests red first; S6 fixtures match — done: 89 tests (ngram 6, index 36, parse 26, folded 21), red E0425 (65 errors); `caller_findings` git wrapper + scan_job_diff/endpoint tests moved to M4.10; exe +15–19 MiB (est.) open for M4.12 gate
- [x] M4.6 experience (`m4/experience`): `experience` + `consolidate`, `experience` table,
  traces 14 days, consolidate formula/prune/archive — verify: tests red first — `3055d10`;
  red E0432 (no module), then experience 14 + consolidate 24 + trace 10 = 48 pass; preferences
  block, 👍/👎 verified, `!learn` deferred
- [x] M4.7 continuity (`m4/continuity`): `repo_identity` (common), `session_registry` +
  `sessionstore` + `continuity` (memory), brief <= 4000 — verify: tests red first — `467128b`; red
  E0432/E0425, then repo_identity 15 + continuity 36 pass; mute stays keyed by repo path (M3)
- [x] M4.8 wave 2 `/api/memory/*` + bearer, `saengharness mcp memory` (mem_search 3-step, HMAC
  `ms_` token, outline/unfold), read-gate hook — verify: API + MCP tests red first — done `86daf9b`: memory_api 6, mcp_memory 13, read_gate 12, mem_search 11 (mem_search not seen red), red E0432; lead wired `CodegraphFolds` (+1 test, red E0425); only 2 read routes (bot writes in-process)
- [x] M4.9 wave 2 feed: observer queue in SQLite (retry 2, concurrency 2), feed after
  record_experience (last 40 tool calls), session end at rollover/thread close, consolidate loop
  6 h, traces prune — verify: queue survives restart test — done `c782cc9`: memory queue 5 (restart resume included), bot memory_feed 3, jobs 39, lifecycle 44, rollover 27; `queue::SCHEMA` appended to MIGRATIONS; session end at rollover, `!clear`, idle-thread delete
- [x] M4.10 wave 2 inject: fresh-session block <= 10000 / 20 obs, recall 5 hits, carry-over,
  repo map, `fit_blocks` <= 16000 + sentinel, in `Backends::run` prompt steps — verify: prompt
  order tests red first — done `36a6240`: memory inject 17, bot memory_inject 3, jobs 37 (3 new suffix tests), common codegraph_diff 6; `caller_findings` git wrapper built, `scan_job_diff` not yet called at job end (M4.12 gate)
- [x] M4.11 wave 2 owner side: `!memory` + `memory_ui` cards `saengharness:memory:{ok|no}:<id>`,
  marker in reply pipeline, nudge every 10 turns — verify: tests red first — done `c9f2587`: memory_ui 14 + curated_rows 3 + jobs nudge test, red E0432 then predicted nudge mismatch; recovered replies (`recover_one`) skip markers; smoke S4.2
- [x] M4.12 close: reviewer pass, README rows,
  `cargo xtask test --all` once, smoke gate S4.1-S4.4 — verify: all exit 0 — 2026-10-22: owner retired live checks for agent-run smokes (`cargo xtask smoke`, docs/smoke-checks.md); `smoke --through M4` S4.1-S4.4 ok (smoke_memory + codegraph/unfold, smoke_memory_ui real Discord, smoke_memory_feed real turn + observer); `test --all` 1884 passed 0 failed 4 ignored (wall 82.5 s)
  - review follow-ups (owner A, 2026-10-22): all 9 fixed, each test red first — queue `cc80a9f` (spawn_blocking `Queue::db`, one tx per observe/summarize/end + enqueue_turn, panic -> `catch_unwind` back to pending; queue 9 pass); read-gate `b0e6cce` (`real()` via dunce resolves links, batch one runtime + one 3 s deadline, token via env `SAENGHARNESS_MEMORY_TOKEN` not file; read_gate pass); bounds `9601451`/`7e60e1b` (experience trim by real bytes, by-file caps 400 + body 64 KiB 413, empty `lounge_port` = OS-picked port, busy port falls back to 0); MCP config env holds placeholder `${SAENGHARNESS_MEMORY_TOKEN}` (CLI expands from its env), token on no file; `test --all` rerun 1870 passed 0 failed; open: CLI env expansion + hook env inheritance unverified live (L4.1/L4.2)
  - hook/MCP file log (owner, 2026-10-22) `6b16d17`: `log::init_tool` via env `SAENGHARNESS_LOGS_DIR`; ctx_cli test red (log file NotFound) then pass, ctx_cli 17 pass
  - live smoke `tests/smoke_memory.rs` (`--ignored`): real claude CLI pass 13 s — CLI expands `${SAENGHARNESS_MEMORY_TOKEN}`, hooks inherit token + logs dir, gate deny + mem_search + outline OK, both log to file; closes the two open risks; S4.1/S4.3 since 2026-10-22

## M5 harness

Owner (2026-10-22, gate A): core loop + DeepSeek + S5.1 first. Env vars/markers are `SAENGHARNESS_USAGE`, `HARNESS_*`.

- [x] M5.1 skeleton: `harness::{cli, session, events, agent}` (prompt/tools/compact land with
  their tasks),
  `saengharness harness run` (clap: `--headless --session-id --session-dir --agent --model --cwd
  --json --force-new --prompt`), prompt on stdin, exit codes 0–4, usage text — verify: arg/exit cases red first — done: `crates/harness/tests/headless.rs`
  21 green, smoke `smoke_harness` green; stand-in runner exits 4 until M5.3
- [x] M5.2 session store: `<session-dir>/<id>.json` RunState, id rule, atomic save, corrupt =
  exit 3, `--force-new`, 5 s snapshots + interruption message, drop unanswered tool calls —
  verify: session-store cases red first — done with M5.1 (store, id rule, atomic save,
  exit 3, `--force-new`); 5 s snapshot cadence, interruption message and dropping unanswered
  tool calls are loop work, moved to M5.3
- [x] M5.3 agent loop: step loop over `common::llm` stream, tool dispatch, 2000 steps +
  STEP_WARNING, recovery <= 3, `max_retries` 3, `<think>` routing in the step, JSON-lines events
  (start/text/tool_call/tool_result/reasoning_*/error/finish/run_result), `SAENGHARNESS_USAGE` +
  `_LIVE` on stderr, stderr log `[ISO] [harness:<lvl>]`, DeepSeek preset (`DEEPSEEK_API_KEY`,
  agent base3 = deepseek-flash), 5 s snapshots + interruption message + drop unanswered tool
  calls (from M5.2) — verify: mock-provider loop tests red first
  — done: `crates/harness/src/{run,tools,log}.rs`, `tests/agent_loop.rs` 10 + 9 unit green (red =
  missing module only, tests written with the code), `smoke_harness` real DeepSeek turn exit 0
  (`SAENGHARNESS_USAGE {"input":70,"output":42,"cache_hit":0}`). No tools registered yet (M5.5),
  stand-in system prompt `agent::SYSTEM_PROMPT` (M5.4), `totalCost` 0 (M5.10: not built, cost comes only from
  OpenRouter provider metadata `usage.cost`; direct DeepSeek = 0
  too; balance and peak do not need it), no steering/abort
  (M5.11)
- [x] M5.4 system prompt: base3 template + CLI appendix, CURRENT_DATE, knowledge files (AGENTS.md
  before CLAUDE.md, home files), skills (`.claude/skills`, `.agents/skills`), git changes, memory
  block — verify: prompt assembly tests red first — done: `prompt.rs` + `skills.rs`,
  `tests/system_prompt.rs` 5 + agent_loop freeze test (11 total) green; NOT seen red first (code
  written before the first run). Memory block dropped (bot injects it); skills feed the `skill`
  tool (M5.5); live smoke: AGENTS.md code word answered by DeepSeek
- [x] M5.5 core tools: read_files, write_file, str_replace, edit_files, list_directory, glob,
  tree, run_terminal_command (Git Bash, 50k spill, rule hook in-process fail-open), code_search
  (grep crates), write_todos, skill (`skills::available_xml` in its description), ask_user (`pending_ask.json`) — verify: tool tests red first
  - [x] base: `tools/` module, `ToolCtx.session_dir`, `invalid`/`expected`/coerce, `paths.rs`,
    `ignore.rs` (`ignore` crate) — unit 7 green (written with the code, NOT seen red); smoke_tools
    agrees with `git check-ignore` on 10 paths
  - [x] listing: list_directory, glob, tree (`listing.rs`, `file_tree.rs`) — 21 green (written
    with the code, NOT seen red); smoke_tools_listing glob == `git ls-files` on real repo
  - [x] files: read_files, write_file, str_replace, edit_files (`files.rs`, `edit.rs`) — 25
    green (NOT seen red); smoke_tools_files: all four via `all()` on temp repo, real o200k +
    `.gitignore`
  - [x] exec: run_terminal_command, code_search (`terminal.rs`, `search.rs`) — 29 green (NOT
    seen red); smoke_tools_exec 4/4: tree kill on timeout + on drop, spill file, code_search
    over repo
  - [x] rule hook + trailer (M5.12 A6): `common::rule_hook` shared by `hook rule` and
    `run_terminal_command` (fail-open, WARN), bot writes `rule_hook.json` per turn, harness env
    `SAENGHARNESS_RULE_HOOK`, `[saengharness] rule_check`; description says no commit trailer. Red
    first: common 13 (`unresolved import common::rule_hook`), harness 1 (command ran), ctx_cli
    18 (+1, `EOF while parsing`), tools_exec 30 (+1, "trailer still in description"),
    harness_rollover 18 (+1, `left: None`). S5.12 3/3 green, 3.6–4.9 s
  - [x] session: write_todos, skill, ask_user (`session_tools.rs`, run.rs todo loop guard +
    ask_user event) — 18 green (NOT seen red); smoke_tools_session: real DeepSeek loads skill
    code word, writes todos, asks user, event id == `pending_ask.json`, 3.8 s
- [x] M5.6 bot backend `harness`: spawn `saengharness harness run` per turn (env minus token/PAT,
  stdin prompt, session dir), parse events into reply + progress + watchdog, usage record;
  default backend runs — verify: runner tests on recorded events red first; smoke S5.1
  - done 2026-10-23: `backends/harness_turn.rs` + `harness.rs`; harness_result 8, backends 24 tests
    (5 new, red first on "not built yet"); S5.1 green: DeepSeek 1 call ~5 s, notes.txt edited,
    reply posted + read back. Open: boot wiring has no harness model store (agent default model)
- [x] M5.7 token estimate (o200k x1.35, image 1600, +8/msg) + mechanical compaction (budgets
  20k/50k, tail 0.16, summary 0.25, 30 min gap >= 140k, overflow retry) — verify: compact-history cases red first
  - done 2026-10-23: `harness/src/compact.rs`, wired in `run.rs` (per-step, overflow retry x1,
    `RunState.ended_at` cache gap); bot env `HARNESS_HOSTED_MAX_CONTEXT_TOKENS` (100000) +
    `harness::compact_notice`. Tests: compact_history 35 (red: unresolved import), agent_loop 13
    (2 new, red with retry disabled), harness_result 11 (3 new, red: missing fn); S5.8 green:
    11507 tokens compacted at max 2000, answer intact, 3.6 s
- [x] M5.8 rollover tokens-only 100000 + handoff/seed, `!harnessnew` (`--force-new`) + auto-arm,
  idle retry x1, ask-back — verify: rollover tests red first; smokes S5.2, S5.3
  - done 2026-10-23: `backends/harness_turn.rs` rollover (`HARNESS_ROLLOVER_TOKENS` 100000,
    `harness_rollover.json`), handoff + `claude::run::seed_from`, idle retry x1, ask stash;
    `!harnessnew` (`commands.rs`), ask card in `jobs.rs`. Tests: harness_rollover 15 (12 red
    first: missing fns / 1 spawn vs 2 / no ask stash), commands 28 (+1 red), jobs 40 (+1 red);
    claude_run 48 + rollover 27 still green. S5.2 green 1.7 s + 1.7 s (reply `UNKNOWN`); S5.3
    green 1.6 s + 9.3 s (session 9446 tokens at threshold 1000, handoff 3880 chars, word kept).
  - open: auto-arm on a degenerate reply moved to M5.9 (needs degenerate detection); durable ask
    gate (answer by button resumes the turn) M6; `harness: handoff called a tool` WARN not unit-tested
- [x] M5.9 llama-variant (llama.cpp, `LLAMACPP_BASE_URL`, local budget) + openai-variant (z.ai
  glm), harness models on dashboard (`harness_models`), measure context 120k vs 160k (Open 32)
  — verify: provider/model-resolver tests red first; smokes S5.4, S5.5
  - done 2026-10-23: `VARIANTS` + one `run_harness(variant)`; providers/local budget in
    `crates/harness` (`client_config`, `model_budget`); `harness_models.rs` store + dashboard 🧮
    line/select from `Models::new_thread_model`; boot `wiring::harness_backends` (fixes
    `backend: model store missing`); degenerate reply arms `--force-new`. Tests: providers 7,
    harness_models 13, backends 30 (+7), dashboard 20 (+3), model_resolve 13 (+1), wiring 2 (+1),
    harness_result 11; red first (E0432 / E0425 `harness_backends` / E0599 `new_thread_model`,
    "not built yet" replies, missing `🧮 Model`, store `None` after click). S5.9 (dashboard)
    green 3.0 s.
  - open: S5.4 + Open 32 measurement blocked — 2026-10-23 owner started llama-server
    (`/v1/models` ok, Qwen3.8-27B IQ3_S); S5.4 run 178.8 s: "The connection kept dropping
    mid-response after several retries", after which :18080 refused again (curl rc 7, host pings):
    server died during the turn: confirmed Vulkan `ErrorDeviceLost` on Vulkan0 mid prompt
    processing (server-side GPU fault; see S5.4 row);
    S5.5 z.ai turn blocked (`.dev` `[harness] openai_base_url` / `openai_api_key` blank); vision
    env `HARNESS_OPENAI_VISION` deferred; thread-name model badge; `parse_result` error text says
    "Harness" for every variant; real client click on the select unverified
- [x] M5.10 `!balance` (DeepSeek balance report), peak gate + `!ok` — verify: tests red
  first; smoke S5.6 — `balance.rs` 6, `peak_gate.rs` 8, `commands.rs` 34 (+6), dispatcher 21,
  lifecycle 44 green; red: E0432 `bot::balance`/`bot::peak`, routing off = `left: ["harness usage"]`;
  S5.6 real fetch 248 ms, 3 posts read back, 6.0 s; `HARNESS_PEAK_CONFIRM` default on. Open:
  real `!ok` typed in a client unverified; `totalCost` not built (see M5.3)
- [x] M5.11 `!kill` mid harness turn: Job Object tree kill, no `saengharness harness` left — verify:
  kill test red first; smoke S5.7. Done: `run_harness` stops on owner kill after handoff/main
  (handoff kill had seeded a 2nd main run: red `left: 2 right: 1`; main kill said "Harness ไม่ส่ง
  ข้อความ": red); snapshot every changed step (red: "no snapshot holds the tool step"). Tests:
  harness_rollover 17 (+2), agent_loop 14 (+1). S5.7 4.5 s: kill at 4.3 s, turn back 217 ms, 4
  pids gone. Open: steering not built. Idle-retry wait kill:
  fixed in M5.12s
- [x] M5.12 built-ins — verify: tool tests red first
  - [x] A1 memory tools native as `repo-memory__{mem_search,outline,unfold}` (MCP name
    `<server>__<tool>`): `tools::set_host_tools` seam, bin `host_tools` -> `mcp_memory::harness_call`,
    env `mcp_memory::harness_env` from `harness_turn`. Red first: harness host_tools 1
    (`unresolved import set_host_tools`), bot mcp_memory 17 (+3; nested-runtime panic -> `left:
    "mem_search failed: internal error"`). harness_rollover 19 green. S5.14 3/3, 2.7-3.4 s
  - [x] A2 subagent tool native as `gemini-subagent__gemini_subagent` (MCP name; tool =
    `mcp_subagent`): bin `SubagentTool` -> `mcp_subagent::harness_call` + `AgyCall`, env
    `hooks::subagent_env` (one builder with the claude MCP config) from `harness_turn`. Red first:
    bot mcp_subagent 14 (+3, E0425 new fns), harness_rollover 20 (+1, `left: None`); ctx_sandbox
    17, mcp_memory 17 green. S5.15 3/3 real agy, 11.4-13.2 s
  - [x] A3 memory tool as `memory`: `bot::memory_tool` over `memory::curated::Store`
    (origin `harness`) + `ToolTurn` consolidation cap (`applyConsolidationCap`), bin
    `CuratedMemoryTool`, env `MemoryUi::harness_env` (resolved approval) from `harness_turn`;
    staged writes wait on `!memory pending` (no auto-card). Red first: memory
    curated 33 (+1, E0432 `ToolTurn`), bot memory_tool 7 (new, E0432), harness_rollover 21 (+1,
    `left: None`). S5.16 3/3, 4.3-5.4 s incl. Discord card. Review nudge (`reviewNudge`) added
    in M5.12 B: `LlmRunner::prompt_hook` -> `memory_tool::review_nudge`; red first: harness
    agent_loop 15 (+1, E0609 `prompt_hook`), bot memory_tool 11 (+4, E0432 `review_nudge`). S5.18
    3/3, harness 3.3-3.6 s
  - [x] A4 read gate in-process (`bot::read_gate`, no duplicate): `files::set_read_gate` seam,
    bin `src/harness_builtins.rs` -> `read_gate::harness_notes`, env `SAENGHARNESS_READ_GATE` from
    `harness_turn`. Red first: harness read_gate 6 (`unresolved import set_read_gate`), bot
    read_gate 16 (+1, nested-runtime panic -> `left: []`), harness_rollover 19 (+1, `left:
    None`). S5.13 3/3 green, 3.4-3.9 s
  - [x] A5 skill tool: all 6 `skill.test.ts` cases already covered
    (tools_session `skill_*`). One gap fixed: `disable-model-invocation` is a YAML boolean
    (`True`/`TRUE` = user-only; a non-boolean drops the skill). Red first: tools_session 19 (+1,
    `left: String("---
name: caps...")` = user-only skill loaded). S5.17 3/3, 3.1-4.2 s
  - [x] A6 M5.5 leftovers: rule hook R4–R6 in-process, trailer placeholder (see M5.5)
  - [x] B view_image (WinRT OCR), read_url, suggest_followups (other agent)
    - [x] B1 suggest_followups: harness tool (`suggest-followups.ts`) + base3 "Suggest next
      steps" prompt bullet; bot `harness::followup_chips` (last `tool_call`) stashed by
      `harness_after`, ask card wins (M5.8). Fixed: V2 cards failed client-side validation
      (`Twilight::send` set `IS_COMPONENTS_V2` after `components()`). Red first: tools_session 21
      (+2, E0432 `SuggestFollowups`), system_prompt 5 (bullet missing, panic :63), harness_rollover
      22 (+1, `left: []`), bot lib out 8 (+1, `request fields have invalid values`). S5.19 5/5,
      3.8-4.6 s (harness 2.4-3.0 s)
    - [x] B2 read_url: harness tool `tools/web.rs` (`read-url.ts` + `ssrf.ts`), registered in
      `tools::all`. Red first: tools_web 20 (E0432 `harness::tools::web`), then 20/20 in 0.05 s.
      S5.20 3/3, 2.7-3.0 s (direct 0.2 s, harness 2.6-2.9 s)
    - [x] B3 view_image: harness tool `tools/image.rs` (`view-image.ts`, WinRT OCR via Windows
      PowerShell, JPEG re-encode), `Message::Image` -> user `image_url` part, compaction keeps the
      newest image; bot forwards `[harness] openai_vision` as `HARNESS_OPENAI_VISION`. Red first:
      tools_image 13 (E0432 `harness::tools::image`), common wire 34 (+1, E0599 no variant `Image`),
      bot backends openai_variant 3 (+1, panic :369 no `HARNESS_OPENAI_VISION`); green: agent_loop 16,
      compact_history 37, tools_image 13 (4.9 s, real OCR). S5.21 3/3, 2.7-3.3 s (direct 0.2-0.3 s,
      harness 2.2-2.9 s). Open: no GIF decoder (GIF > 1 MiB fails to load)
- [x] M5.14 `!<key>` backend shorthand + fuzzy (`cmd:!backend`): `run_shorthand`
  sends a `BACKENDS` key to the `!backend` path; channel lock dropped (one store write) — verify:
  red first commands 3 new (`left: "claude" right: "gemini"`, thread `left: []`), then commands
  37, dispatcher 21, dispatch 26 green; S5.22 3.7 s
- [x] M5.15 owner kill during a claude rollover handoff: seeded run still started (confirmed;
  agy has no handoff run, its retry follows stall verdicts only) — verify: red first claude_run 2
  new (`only the handoff ran left: 2 right: 1`, `no fresh retry after a kill left: 2 right: 1`),
  then claude_run 50, harness_rollover 22 green; one check `Backends::owner_killed` for harness +
  claude; S5.23 4.3 s (handoff pid at 57 ms, turn back 211 ms after the kill, no 2nd pid)
- [x] M5.16 card text past the limit was cut (`cards.rs` `cap`, 3799 + `…`): now split, never cut
  (`split`: card keeps the tail within 3800 chars / 9000 bytes, head = `lead` messages first);
  found + fixed live: a Thai card past 2000 bytes failed twilight validation and past ~10,000
  bytes Discord's 413 (40005), so long Thai cards never posted — verify: red first action_card
  (`card text was cut`, `Followup card refused: request fields have invalid values`, `card text
  10972 bytes`), cards (`left: 1 right: 3`), then action_card 9, cards 6, router 14 green; S5.24
  4.1 s (3 messages in 1545 ms, full text read back). Button labels untouched (letters)
- [x] M5.12r review fixes (harness tools, run loop, rule hook) — 14 findings fixed in 10 commits, smokes S5.25-S5.34 green; 3 suspicions checked
  - [x] str_replace: whitespace-only miss, fallback match count, per-line EOL — red: `left: Null`
    x2 (corrupting success), `left: "a\r\nB\r\nC\r\nD\r\nd\r\n"`; tools_files 28 green; S5.25 8 ms
  - [x] run_terminal_command: timeout keeps output, exit ends the call (500 ms pipe grace), logs
    program only; read_url logs host only — red: `left: Null right: "partial\n"`,
    `left: Null right: "started\n"` (timeout), command + URL token in INFO logs; tools_exec 33
    green, tools_web 21 green; S5.26 545 ms / 1014 ms
  - [x] read_url: each hop pinned to its checked addresses (`resolve_to_addrs`) — red: `left: 1`
    (local server reached after a public check); tools_web 22 green; S5.27 607 ms + 2 s probe
  - [x] glob: memoised matcher, brace cap 4096, walk in spawn_blocking + 30 s timeout — red:
    `star backtracking left: None` (still running at 2 s), glob finished before a 1 ms timer on a
    current-thread runtime; tools_listing 23 green; S5.28 206 ms
  - [x] rule hook: whole-word grant words, git global options, env/wrapper prefixes, cargo/npx/
    go/make runners — red: `FOO=1 npm test` passed, `git -C . push` not denied, `latest` granted
    the suite; common rule_hook 16 green, harness rule_hook 1 green; S5.29 11 calls in 408 ms
  - [x] run loop: cache gap weighed before step 1 only — red: step 2 got `<conversation_summary>`
    (cache_expiry mid-turn); agent_loop 17 green, compact_history 37 green; S5.30 red on the old
    code (`cache_expiry` at 153633 tokens), green 4185 ms
  - [x] code_search: `.env` secrets and ignored files skipped unless read-allowed — red:
    `env secret leaked: Found 13 matches .\.env:` (`--no-ignore --hidden`); tools_exec 34 green,
    tools_files 28 green; S5.31 19 ms
  - [x] paths: `relative` strips verbatim/UNC prefixes on both sides — red: `left: None right:
    Some("src\\a.rs")` for root `\\?\C:\proj`; harness lib 21 green; S5.32 red on the old code
    (gitignored file read as `hidden`), green 5 ms
  - [x] harness bin: tools built per turn from `--cwd` (`LlmRunner::tools_for`) — red (S5.33 on
    the old bin): `Skill 'smoke-word' not found`; unit test is new code (compile red only);
    agent_loop 18 green; S5.33 green 2.5 s
  - [x] view_image: media type from the bytes (`image::guess_format`), `gif` feature on — red:
    PNG named `.jpg` sent as `image/jpeg`; GIF encode `Unsupported(... Name("Gif"))`;
    tools_image 15 green; S5.34 green 244 + 252 ms
  - [x] suspicions, no change: OCR spawn already `kill_on_drop(true)` (`common::process::tokio_command`);
    think-only reply = another step and `pending_ask.json` never deleted are both intended behaviour
    (`run-agent-step.ts` `isThinkOnly`; headless marker), bounded by `MAX_AGENT_STEPS` 2000
    — owner gate 2026-10-23: keep the 2000-step cap (no early stop on think-only)
- [x] M5.12s bot review fixes (harness turn, kill, jobs) — 3 findings + 1 suspicion fixed; tests
  harness_rollover 27 (+5), kill_job 21 (+2), jobs 41 (+1) green; smokes S5.35-S5.38 green (45 s +
  7.5 s). Red: retry-wait kill `KillReport { killed: [], any_pid_missing: true }`; retry-run kill
  `left: "⚠️ Harness ไม่ส่งข้อความอะไรกลับมา…"`; failed forced-new / harnessnew `left: None right:
  Some(130000)`; refusal `marker lost by a refused turn`; closed thread `stale ask stash`. Left:
  force-new marker per channel; dashboard model pick repaints on rejection
- [x] M5.17 harness idle retry never fired: the bot matches `Connection timed out: no data was
  received`, the harness idle guard said `The request went silent ...`. Guard now speaks the
  fetch-idle text (`common::llm::IDLE_TIMEOUT_PREFIX`, bot mark aliases it) with the real limit;
  `LLM_IDLE_TIMEOUT_SECONDS` overrides 280 s. Red: stall test panicked on `The request went
  silent ...`; env test `left: 280s right: 2s`. Green: agent_loop 19, providers 8, llm_stream 17,
  harness_rollover 27; smokes S5.37 (kill 2805 ms) + S5.39 (retry answers, 18.2 s) on a local
  stalling provider, 19.9 s. Also fixed stale `view_image` test (fake PNG bytes since b42fdf9)
- [x] M5.13 close: reviewer pass, README rows,
  `cargo xtask test --all` once, `cargo xtask smoke --through M5` — verify: all exit 0 —
  2026-10-23: done except S5.4 + S5.5 (blocked: `LLAMACPP_BASE_URL` / `HARNESS_OPENAI_BASE_URL`
  missing in env and `.dev/config.toml`). Reviewer pass = M5.12r + M5.12s. 8 retired M5 features got checks
  (registry/provider tests + S5.40
  real binary, exit 4 `is not supported`, 12-17 ms). `test --all`: 2286 passed, 1 failed, 53 ignored (tests 78.2 s,
  wall 177.2 s); failure `error_chunk_message_fallbacks` (expected sorted keys; workspace build
  unifies harness's serde_json `preserve_order`): `common` now enables `preserve_order`
  (JSON.stringify order), expectation `{"message":"","code":"x"}`, red `left: {"code":"x",...}`
  then common lib 152 passed. `smoke --through M5` (244 s): 39 ok, S5.4/S5.5 blocked, S5.12
  failed once (first error line only, model turn) then passed 6/6 alone (3.4-3.7 s)

## M6 owner flow

Modules: `gate`,
`goal`, `goal_ui`, `preference`, `path_rules`, `held_notice`, `verify_gate`, `sloppy_guard`,
`rule_check`, `tree_watch`, `self_repair`, `capabilities`, `report`. Plan:
[architecture.md#owner-flow](architecture.md#owner-flow), `#verify-gate`. State moves from
json files to SQLite (tables goal, goal_items, goal_history, gates, preferences, cards); markers
`SAENGHARNESS_*` only; reuse `memory::curated::marker::json_object_after`.

- [x] M6.1 gate store + `SAENGHARNESS_GATE` marker: open/resolve/close-for-thread, latest 20 closed
  kept, `apply_gate_markers` (strip, pipeline order, skip on error), harness `ask_user` to a
  durable gate, `gates_block` inject, resume prompt — verify: tests red first
  — done 2026-10-23: red = E0432 unresolved import bot::gate; green 33 `--test gate` +
  41 `--test jobs`; smoke S6.9 pass 0.1 s; card/remind M6.2, inject M6.3 (docs/gate.md)
- [x] M6.2 gate card + answer by button/reply resumes the parked turn; remind loop
  (`SAENGHARNESS_GATE_REMIND_HOURS` 24, checked every 1800 s, `loop_runs`) — verify: tests red first; smoke S6.1
  — done 2026-10-23: red = E0432 unresolved `bot::gate_card` / `bot::loop_runs` (+ missing
  `due_reminders`, `remind_text`; 4 + 18 errors), dispatcher reply test red on prompt without
  the resume block; green 24 `--test gate_card`, 14 `--test gate_remind`, 33 `--test gate`,
  21 `--test dispatcher`; smoke S6.1 live pass 4.75 s (docs/gate.md)
- [x] M6.3 goal store + `SAENGHARNESS_GOAL` marker (propose/activate/met/append/clear, history,
  `goal_block` + `maybe_inject_goal`, sub-goal section) — verify: tests red first
  - done 2026-10-23: `bot::goal` ([goal](goal.md)); red on a stub: goal 1/16 pass (`Invalid("stub")`),
    goal_marker 3/16 (garbage marker kept: `left: "hello␤SAENGHARNESS_GOAL {not json␤bye"` vs
    `right: "hello␤bye"`, ␤ = newline);
    green 16/16 + 16/16; smoke S6.10 passed (107 ms). Not wired into the turn pipeline yet: M6.4
    adds pre-turn inject + post-turn markers with the card.
- [x] M6.4 goal card (`goal_ui`: confirm/discard, tick items, history); one resolver for the
  card and the inject block — verify: tests red first; smoke S6.2
  - done 2026-10-23: `bot::goal_ui` + jobs/router wiring ([goal](goal.md)); red: E0432
    unresolved import `bot::goal_ui`, then one-resolver test `✅ เสร็จครบ` expected, card showed
    `🟢 active` (fixed: status settled on read); jobs goal tests red with wiring off (`goal block`
    missing, marker kept); router red `left: Proposed right: Active` with the arm removed.
    Green: goal_ui 16, goal 16, goal_marker 16, jobs 46, router 16, preference 20, gate 15.
    Smoke S6.2 non-Discord part passed (144 ms); Discord part compiled only.
- [x] M6.5 preferences + `SAENGHARNESS_PREFERENCE` card (scope repo/thread/global/path, block
  ≤1200, 👍/👎 verified) + path rules (`paths:` front matter, BOM) — verify: tests red first; smoke S6.5 (new row)
  — done 2026-10-23: preference 20/20, path_rules 15/15, jobs 43, router 15 green (red first: compile
  unresolved import `bot::preference` / `bot::path_rules`; jobs marker kept in reply; router
  scope `Global` vs `Thread`); smoke S6.5 path-rules part run (22 ms), Discord part compiled
  only. 👍/👎 verified = `feedback`, left for M7. Inject: M6.3; `touched_rules`: M6.8
- [x] M6.6 held notice: post-turn notices folded behind 📄, expand/fold in place, state 14 days
  in `cards` — verify: tests red first; smoke S6.3
  Done: `bot::held_notice` ([held-notice](held-notice.md)); red `error[E0432]: unresolved
  import `bot::held_notice``, then `held_notice` 6/6 pass (startup-registration test
  dropped, stateless router); smoke S6.3 written, compiled only (`--no-run`), not yet run
- [x] M6.7 tree watch (20 paths per turn, snapshot in SQLite, files changed outside the
  thread) + sloppy guard (own diff: TODO, bare except, debug leftovers) — verify: tests red first; smoke S6.6 (new row) — done: red
  `error[E0432]: unresolved import `bot::sloppy_guard`` / `bot::tree_watch`; green 55 + 16;
  S6.6 pass 709 ms; wired in `jobs.rs` (inject, baseline, turn-end row, post-answer scan via
  `post_held_prompt` seam for M6.6; gate hold M6.1; verify M6.8)
- [x] M6.8 verify gate (`SAENGHARNESS_VERIFY` off by default; repo test command order and
  `SAENGHARNESS_VERIFY_COMMAND` per architecture.md, 600 s, concurrency 2 / 1 per repo, Job Object,
  ⚠️/⏸️/⚪, fix prompt) — verify: tests red first; smoke S6.4
  Done 2026-10-23: `bot::verify_gate` + `tests/verify_gate.rs` 48 green (red: unresolved
  import `bot::verify_gate`); smoke `smoke_verify_gate` green 11.8 s (S6.4 verify part; row
  unticked until M6.9 covers the repair job). Posting/held/⚪ wiring left to M6.1/M6.6/M6.7.
- [x] M6.9 self-repair evidence packet + 🛠 card (watchdog trips silent/tool P1, loops P11, eval
  zeros) — verify: tests red first; smoke S6.4
  - done 2026-10-23: red = `unresolved import bot::self_repair`; wiring red = no card after the
    trip notice (jobs.rs). Green: self_repair 13/13, jobs 42/42, router 14/14, backends 31/31.
    Smoke `tests/smoke_self_repair.rs` (S6.4b): real loop trip packet passed (3.3 s); Discord
    part compiled only. P2 `eval_zero_packet` not wired (M7).
- [x] M6.10 rule check (R1–R8, P6, P7 after an owner turn, one ❌ embed) — verify: tests red first; smoke S6.7 (new row). Red: E0432 `unresolved import
  bot::rule_check`. Green: rule_check 65 passed; smoke S6.7 non-Discord part 1 passed (R1 R3 R5
  R6 R8, 0.5 s), Discord part compiled only. R3 trailer now `SAENGHARNESS_RULE_CHECK_TRAILER` (blank
  = off); notice not yet behind held_notice (M6.6)
- [x] M6.11 capabilities registry + health checks (boot + every 6 h, changes only; bundled
  binaries check retired) + daily report (dashboard button, once per day, 06:00 reset, leases)
  — verify: tests red first; smoke S6.8 (new row)
  - Red: `error[E0432]: unresolved import `bot::capabilities`` / `` `bot::report` ``; dashboard
    press-once seen red by mutation (used-today check off: `left: 4 right: 3`), restored.
  - Green: capabilities 16/16, report 20/20, dashboard 23/23 (3 new). Smoke S6.8 health part
    1/1 on this machine (54942 MB free); Discord part compiled, not run (no `.dev`).
- [x] M6.13 post-turn integration (`bot::post_turn`): sloppy scan + touched path rules, rule
  check and verify gate notices through `held_notice`; verify red = held prompt the owner sends,
  never an auto fix job; `continuity::record_turn` with the verdict inside the experience write;
  registry ids gate/preference/self_repair/verify_gate/sloppy_guard; `!kill` cancels the
  thread's background check
  - Red: E0432 `unresolved import bot::post_turn`, E0407 `post_check`; sloppy "the prompt went
    out unfolded"; rule check description `Some("❌ **R1** ...")` vs None; kill `left: []
    right: ["`91f7fc67` (background check)"]`; capabilities panicked `gate`.
  - Green: jobs 50, rule_check 65, capabilities 16, memory_feed 3. Smokes `--ignored`:
    sloppy_guard 0.85 s, verify_gate 12.5 s (held red via `SystemDeps::for_turn`), health_report
    real checks, rule_check judges; Discord parts (rule_check held notice, health report)
    compiled only (`--no-run`). Goal card/pre-turn inject: M6.4; gate card/remind: M6.2
- [x] M6.12 close: one full-suite run, `cargo xtask smoke --through M6`
  exit 0; S5.4 retried if the llama server is back
  - Done 2026-10-23: `test --all` 2696 passed, 0 failed, 69 ignored
    (283.7 s); smoke --through M6: every S6 row ticked. S6.5 found a real bug: the preference click repaint
    used `Edit::default()` (`DeleteButton::Always`) and grew a ✖; fixed in `router/clicks.rs`,
    router test red `a repaint grew a ✖` then 16/16. S6.15 test matched Debug text (Thai escaped),
    now matches the button label.
  - S5.4 (llama server) and S5.5 (`HARNESS_OPENAI_BASE_URL` in `.dev/config.toml`) fixed by
    the owner; rerun 2026-10-23: S5.4 79.6 s, S5.5 9.0 s; `smoke --through M6` exit 0

## M7 lead, eval, skills, learning

Modules: `skills`, `budget`,
`quota`, `lease`, `receipt`, `feedback`, `learning`, `lead`, `lead_ui`, `prompt_eval`,
`prompt_eval_ui`. Plan: [architecture.md](architecture.md) `#lead`, `#prompt-eval`,
`#skills`, `#experience-and-learning`. One branch `m7/<n>-<name>` per task, merged into `main`.

- [x] M7.1 skills: 14 embedded skills, `<data>/skills/` first, `active_skills` table, `!skills`,
  `!skill <name>`, `!skill on/off` — verify: tests red first; smoke S7.5
  — done 2026-10-23 (`7550a06`): red E0432 `bot::skills`, mutation red `off ... reports a failed
  cancel`; green skills 21, commands 38, jobs 53, capabilities 16; S7.5 passed 18.6 s
- [x] M7.2 budget + quota: `SAENGHARNESS_THREAD_TOKEN_CAP` (0 = off), budget gate, quota parsing —
  verify: tests red first; smoke S7.6
  — done 2026-10-23 (`85fb366`): red `the capped call never spawns left: 2 right: 1`; green
  backends 35, budget 12, gate 33, gate_card 24, quota 9; S7.6 passed (cap 20000 tripped at 20486)
- [x] M7.3 lease + receipt: `leases` table (whole repo, no TTL, takeover when the holder ends),
  receipts — verify: tests red first; smoke S7.7
  — done 2026-10-23 (`49671ff`): red E0432 `bot::lease`; green lease 13, receipt 18, dashboard 24;
  S7.7 passed 0.64 s
- [x] M7.4 feedback: owner 👍/👎 on a reply sets verified (`reply_messages` reply id to job) —
  verify: tests red first; smoke S7.8
  — done 2026-10-23 (`a396820`): red `13 failed` (`reply_messages_round_trip left: 0 right: 2`);
  green feedback 20, jobs 53; S7.8 passed 5.3 s (real REACTION_ADD); `bg:feedback` waits for M7.5
- [x] M7.5 learning: `!learn`, failure/success clusters, `-v{n+1}` drafts, judge on harness
  (`VERDICT:`), `!skill judge|approve`, rate limit — verify: tests red
  first; smokes S7.3, S7.4
  — code merged 2026-10-23 (`526e0eb`): green learning 39, router 16, jobs 54; S7.3, S7.4 passed 2026-10-23
- [x] M7.6 lead + lead_ui: `!lead` card rounds, `lead` table, strategy=parallel ≤3 dispatch
  lines (non-local subs) — verify: tests red first; smoke S7.1
  — code merged 2026-10-23 (`fb3edb1`): green lead_loop 53, lead_contract 32, lead_state 21,
  lead_ui 19, commands 41; S7.1 passed 2026-10-23
- [x] M7.7 prompt eval + ui: `!eval` / `!evaluate`, `!eval arm`, `eval_runs` table,
  `<data>/eval-runs` — verify: tests red first; smoke S7.2
  — code merged 2026-10-23 (`0e17f9e`): green prompt_eval 67, prompt_eval_run 14, prompt_eval_ui 43,
  self_repair 15, commands 44, dispatch 27; S7.2 passed 2026-10-23
- [x] M7.8 close: one full-suite run, `cargo xtask smoke --through M7`
  exit 0
  - Done 2026-10-23: smoke --through M7 exit 0 (66 rows ok);
    `test --all` 3097 passed, 1 failed (`log_fields::no_tracing_event_has_a_message_field`: feedback.rs
    tracing field `message`), 77 ignored (261 s); fixed to `message_id`, log_fields 2 + feedback 20
    green

## M8 work, kanban, lounge, ops, terminal, tray

Modules: `azdo`, `branch_names`,
`daily_work`, `kanban`, `kanban_api`, `kanban_runner`, `lounge_api`, `terminal`, `explorer`,
`idle_restart`, `storage_cleanup`, `usage_dashboard`, `state_sync`, `tray`. Plan:
[architecture.md](architecture.md) `#work`, `#kanban`, `#lounge-and-scheduler`,
`#ops-loops`, `#state-sync`, `#terminal-and-explorer`, `#http-security`, `#dropped-sec5`. One
branch `m8/<n>-<name>` per task, merged into `main`. `!eval <args>` keeps the Rust full-command
form (owner, 2026-10-23).

- [x] M8.1 `!work`: azdo (reqwest, read-only), branch_names, daily_work; buttons
  `saengharness:work:{ok|replan|no}:<wi>`; on/off in the DB; NameError fix — verify: tests red first; smokes S8.1, S8.2
  — merged 2026-10-23 (`2d820de`): red E0432 `bot::work`; green daily_work 101, commands 44;
  S8.1 passed 2.00 s, S8.2 passed 7.55 s (fake AzDO, real git + Discord)
- [x] M8.2 kanban: kanban, kanban_api, kanban_runner; `/kanban` + `/api/kanban` on the lounge
  port; HTTP security (Host/Origin/JSON, `SAENGHARNESS_API_SECRET`); `!kanban` — verify: tests red first; smoke S8.3
  — merged 2026-10-23 (`065ddbf`): red E0432 `bot::kanban_runner`; green kanban 20, kanban_api 13,
  kanban_page 7, kanban_runner 25, jobs 55; S8.3 passed 1.74 s
- [x] M8.3 terminal + explorer: portable-pty + vt100 (spikes S7), `!terminal`, `!ls`/`!explorer`
  — verify: tests red first; smokes
  S8.4, S8.5
  — merged 2026-10-23 (`624fc9e`): red E0432 `bot::terminal`; green terminal 17, explorer 10,
  dispatch 27; S8.4 passed (Ctrl+C stop 50 ms), S8.5 passed 7.9 s
- [x] M8.4 ops: idle_restart, storage_cleanup (incl. eval-runs prune), `!usagedash post` loop —
  verify: tests
  red first; smoke S8.6
  — merged 2026-10-23 (`dd51ad0`): red E0432 `bot::idle_restart`; green idle_restart 20,
  storage_cleanup 3, usage_board 8, usage_dashboard 23; S8.6 passed 4.3 s, S8.8, S8.9 passed
- [x] M8.5 lounge + scheduler: lounge_api, `lounge_entries` 50, `scheduled_tasks` (no drift,
  busy thread queues FIFO) — verify: lounge tests red first; smoke row added
  — merged 2026-10-23 (`3179b86`): red busy port fell back to `Ok(11185)`, lounge E0432; green
  lounge 12, memory_api 11, backends 36, kanban_api 13; S8.10 passed 0.1 s, S8.11 3/3 runs
- [x] M8.6 state sync: `SAENGHARNESS_SYNC_*` default off, `VACUUM INTO` + scrubbed JSONL, never
  force-push — verify: tests red first; smoke against a scratch repo
  — merged 2026-10-23 (`06c4aff`): red E0432 `bot::state_sync`; green state_sync 18,
  idle_restart 20; S8.12 passed 3.27 s (58 JSONL files, diverged origin tip unchanged)
- [x] M8.7 tray + startup task + global rules sync (coded, off by default) — verify: tests red first; smoke S8.7
  — merged 2026-10-23 (`2fe4c99`): red `children left: [2147483632]`, schtasks calls `0 != 2`;
  green tray 4, startup_task 4, session_rules 11; S8.7 passed 0.26 s, S8.13 0.06 s
- [x] M8.8 close: one full-suite run, `cargo xtask smoke --through M8`
  exit 0
  — 2026-10-24: `test --all` 3362 passed / 1 failed
  (`log_fields`: explorer logged a `message` field, fixed `6d092f4`, log_fields + explorer green);
  smoke run 1 had 14 rows FAILED on LNK1180 (C: full, 3 MB free), stale `target/debug/deps`
  binaries deleted, run 2 exit 0 (79 ok); startup task and global rules sync moved to M9 (owner); Lara assets + ads filter got checks (S8.14)

## Feature usage + REA (owner, 2026-10-24, gate C)
Goal: count feature use so the owner can cut unused features (≥30 days of data first); REA
(`rea-agents` MCP) opt-in via `[rea] command`, reachable from claude turns and harness turns.
- [x] U1 `feature_usage` table + hits (cmd, shorthand, click, backend, tool) + `saengharness diag
  usage [--days 30]` — verify: `feature_usage::` 7 + `diag_cli::usage` 2 green, S9.9 dated —
  7/7, 2/2, S9.9 passed (36 never-used names on an empty temp db)
- [x] R1 `[rea] command` config: REA server in the claude `--mcp-config` + `mcp__rea__*` allowed;
  missing/failed spawn = WARN, turn runs — verify: hooks test red first, smoke with real REA
  Done: `bot::rea` + `hooks::mcp_config_args_with(.., rea)`; tests/rea.rs 4 + mcp_memory green (21);
  smoke S9.10 passed 17.5 s (207 `mcp__rea__*` tools listed, call reached REA). Bad quote = WARN
  `rea: command not parsed`; failed spawn left to the CLI (server marked failed, turn runs).
  Finding: rea-agents 6.7.0 lists 207 tools; R2 harness must expose a facade (find/schema/call),
  not 207 tool schemas.
- [x] R2 harness MCP client (stdio JSON-RPC initialize, tools/list, tools/call) exposing REA tools
  as harness `Tool`s — verify: fake-server tests, real REA smoke; architecture amended
  Done: `bot::mcp_client` + `rea::Gateway` (facade `rea_find`/`rea_schema`/`rea_call`, lazy start,
  env allowlist, catalog cache, 10 000-byte head+tail cap); claude gets `saengharness mcp rea`,
  harness gets `rea__*` host tools. bot rea 18/18, rea_cli 4/4, smokes S9.10 + S9.11 passed 15.2 s.
  Allowlist proven e2e (stand-in server never sees `SAENGHARNESS_REPO_ROOT`).
- [x] R3 payload rule line for REA, only when `[rea] command` is set — verify: payload test both
  ways
  Done: `rea::RULE` via `Rules::with_line(rea::rule_line)` at boot; bot rea 19/19, session_rules
  11/11; smoke S9.12 passed (haiku, REA never named: ToolSearch, rea_find, rea_schema, rea_call);
  S9.10-S9.12 together 17.0 s.

## Silent error drops (owner, 2026-10-25, gate A)
Goal: every dropped error logs per the agent log convention (docs/logging.md); guard stops new
ones. Baseline 548 unlogged sites (bot 354, harness 69, common 66, memory 34, xtask 13, src 12).
Sub-agents: one branch + worktree each, own `TODO-silent-<area>.md` on its branch; merged by
the lead, which deletes those files and rewrites the baseline.
- [x] SE1 `cargo xtask check-silent` + baseline + pre-commit — verify: 3 unit tests (mutation
  red), S8.16 smoke — pass, 17.8 s; baseline 548 sites
- [x] SE2 triage + fix per area branch (common, memory, harness, bot groups, xtask + src):
  each site gets `warn!` with `error`/`reason` fields or `// silent-ok: <reason>`; feature docs
  `## Log lines` updated — verify: area rows gone from baseline, area tests green — 8 branches
  merged; 545 of 548 sites gone (~110 logged with WARN, rest `silent-ok`), 3 deferred; `cargo check --workspace --all-targets`
  ok; clippy `-D warnings` 26 lines identical before/after (pre-existing on `b990d3b`)
- [x] SE3 production `unwrap`/`expect` on external input reviewed per area — verify: per-area
  list in the branch TODO, fixed sites return `Err`/log WARN — none found (static regexes,
  mutex locks, internal invariants only); harness, misc and common did no separate pass
- [x] SE4 merge all branches, `--write-baseline`, `cargo xtask test --all` once — verify:
  baseline only holds deferred rows with reasons, suite green. Done 2026-10-25: baseline 3 rows;
  `test --all` 3469 passed, 0 failed, 118 ignored (wall 155.6 s); clippy `-D warnings` clean
  after `2951819` (26 pre-existing errors fixed).

## Disk (owner, 2026-10-24, gate C)
Goal: `target/` stays small enough that C: never fills during `test --all` + smoke. Baseline:
237 test exes (6.6G) + pdb 8.5G + rlib 7.6G = 27G after prune; ~60G peak per suite + smoke.
- [x] D1 deps without debug info: `[profile.dev.package."*"] debug = false` — verify: pdb total
  — 621 MB pdb after clean `test --all` (was 8.5 GB)
- [x] D2 one test binary per package: `tests/all.rs` mods every `tests/*.rs`, `autotests = false`;
  xtask maps `<pkg>/<target>::<path>` refs to `--test all <target>::<path>` — verify: test exes
  count, touched tests green — 16 test exes (558 MB, was 237 / 6.6 GB);
  `test --all` 3369 passed, 0 failed. Own `[[test]]` kept: harness
  `rule_hook`, common `log_panic` + `error_webhook_panic` (global subscriber per process)
- [x] D3 `cargo xtask check-tests` in pre-commit: every `tests/*.rs` is a mod of `all.rs` —
  verify: xtask unit test red then green; smoke_git_hooks — 5 packages, 250 modules; S8.16 ok
- [x] D4 worktrees share `target/`: `saengharness-wt/.cargo/config.toml` `target-dir` — verify:
  `cargo metadata` target_directory from a worktree — `C:\1\_Rust\saengharness-wt\../Saengharness/target`
- [x] D5 disk guard: `cargo xtask disk`; `test`/`smoke` prune deps exe/pdb + incremental under
  the floor, else exit 2 with one reason line — verify: unit test, smoke_disk_guard — 3 unit
  tests (2 mutation-checked red), S8.15 ok
- [x] D6 measure: clean target, `test --all` + `smoke --through M8` peak size — `cargo clean
  --profile dev` freed 37.4 GiB; clean `test --all` 230 s, target/debug 5 GB; + smoke 6 GB
  (was ~60 GB peak). Smoke runs one cargo run per file (all-in-one: 10 rows failed on
  contention). M8 smoke: all ok except S5.4 (llama.cpp server device lost, external, as 2026-10-23)

## Dashboard picks + bot job (owner, 2026-10-24, gate B)
Goal: every spawned process dies with the bot; dashboard selects backend / model / effort (claude,
agy, gemini, harness) from the resolvers; defaults claude / opus / medium, persisted; account
button + masked account and usage on the embed.
- [x] P1 bot job: bot + `tray-host` join one kill-on-close job; restart kills members, clears
  kill-on-close, successor survives — verify: `process_bot_job` red (2 mutations) then green,
  S9.15 red then green — 2/2; S9.15 tree of 4 gone in 0.16 s; lifecycle 44/44
- [x] P2 defaults: `SAENGHARNESS_BACKEND` fallback claude, `CLAUDE_MODEL` default opus — verify:
  resolver test, docs — both red first (`left: "harness"`, `left: ("", "medium")`), bot
  tests 2323/2323; `""` in the owner's config = default, no config file change; S9.16 ok
- [x] P3 dashboard selects: backend, claude model/effort, agy/gemini model/effort, harness model
  kept; embed line from the resolvers — verify: renderer-agreement test (stored != resolved), live smoke
  — dashboard 50/50; mutation red (claude stored `fable · medium`, agy env fallback dropped);
  S9.17 4.6 s, S5.9 still ok; real client clicks unverified
- [x] P4 account button + embed masked account and usage %, repaint after switch — verify: test,
  live smoke
  — 5 new tests green (dashboard 52/52); mutation red (stored default, field text, 👤 arm);
  S9.18 3.5 s; real client clicks unverified
- [x] P5 warmup one ping per account by email (owner gate B: real ping smoke), clone fallback,
  labels `{email} - {folder}` — verify: unit red (`left: ["~claude-1", "~claude-2"]`; clone
  fallback `left: 1 right: 2`) then claude_warmup 26/26, claude_account green; S9.19 22 dirs /
  2 emails, 1 real fetch + 1 real ping `.claude-2` ok, 4.5 s
- [x] P6 guard + switch select skip dirs that need a login; expired spare gets one real ping
  first (owner gate C) — verify: unit red then green, live smoke
  — 8 new tests red first (c2 picked not c3, no probe, `needs_login` false, switch Ok);
  claude_/commands/router 316/316; S9.20 1 real ping (ok=false), 1.7 s; real client click
  unverified
- [x] P7 👤 panel login: 🔑 relogin / ➕ add, login card, 📋 code modal, ✅ set default — verify: tests, live smoke
  — 9 new tests (commands::account + router::a_modal 16/16); mutation red (invalid-code branch
  off: `login_failed_text` instead of `INVALID_CODE_TEXT`); S9.21 real oauth URL 465 chars,
  card read back from the test channel, 1.8 s; modal + real click + real code paste unverified;
  ➖ remove not built

## M10 one harness backend with profiles (owner, 2026-10-25, gate B, design rev 3)
Everything in `config.toml`: flat `[provider_<name>]` / `[profile_<name>]`, `api_key` plaintext.
- [x] M10.1 drop `config.local.toml`: boot (`repair::bootstrap` `merge_local`) and `config
  migrate` merge a leftover one into `config.toml` (local wins, backup first), then delete it;
  install merges via `config migrate` — verify: tests red first, live smoke
  — red first: bootstrap `left: []`, broken local `unwrap_err` on Ok, migrate old per-file
  lines; common `config_` 65/65, saengharness `config_cli` 4/4, xtask 13/13; S10.1 real boot
  merged + deleted + backup + log line, 0.05 s; `smoke_install` not run (release build)
  — amended (owner 2026-10-25: "act as if it does not exist"): merge code removed; boot,
  migrate, install, test-bot, `install.ps1` ignore a leftover local file (never read, merged,
  deleted) — red first: test-bot `unwrap_err` on Ok; common `config_` 63/63, `config_cli` 4/4,
  xtask 13/13, clippy clean; S10.1 `smoke_config_local` 1/1, 0.05 s; `smoke_install` not run
- [x] M10.2 config writer (`set` / `remove_section`) + provider/profile reader — verify: tests
  — `config::write` (process lock, backup, flatten check) + `config::profiles` (`Catalog`); repair
  never re-adds `[provider_*]` / `[profile_*]`; red first: E0432 `config::write` / `profiles`,
  repair `left: ["provider_a.base_url", "profile_a.model", "provider.x"]`, remove left a leading
  blank line; common `config_` 72/72, clippy clean; S10.2 real boot 1/1, 0.06 s
- [x] M10.2a config keys from `config.example.toml` (owner, 2026-10-25): example holds every key
  with its real default in native TOML types; `common/build.rs` generates typed keys
  (`config::keys::*`: `StrKey`/`BoolKey`/`IntKey`/`FloatKey`/`ListKey`); getters take a key, the
  default comes from the example, so an unlisted key or wrong type is a compile error — verify:
  tests red first, every call site migrated, clippy clean
  — red first: E0061 `this method takes 1 argument but 2 arguments were supplied` at every old
  `str(key, default)` call; 117 files migrated, workspace tests compile with 0 warnings, clippy
  0 warnings; 1188 bot tests + common config tests pass; smoke S10.3 2 passed 0.02 s
- [x] M10.2b `cargo xtask check-config` in `.githooks/pre-commit`: a key read in source that is
  not in `config.example.toml` (repair defaults) blocks the commit — verify: tests, hook rejects
  — done 2026-10-25: 4 unit tests (prefix-filter mutation red: `left: 2`); repo pass
  `254 files, 165 keys` after marking `HARNESS_LOG_LEVEL` (child env) `config-ok`; smoke S8.16
  extended, 1 passed 24.5 s
- [x] M10.2c install: root `config.toml` always prepared before the build (missing = copy of the
  example), repaired, then embedded even when the installed config is kept — verify: tests,
  smoke — xtask install unit 7/7; S10.5 smoke_install 3/3 (857.62 s, serialized)
- [x] M10.2d exe recreates a missing `config.toml` from the embedded copy — verify: smoke —
  S10.4 smoke_config_bootstrap 1/1 (0.06 s)
- [x] M10.2e AGENTS.md rule + docs/config.md — verify: docs read back — `AGENTS.md` "Config
  keys" section, docs/config.md + docs/dev-scripts.md#install updated
- [x] M10.2f install skips the `build.rs` touch when the newest release build embedded the same
  root config (`last_embedded`) — verify: `cargo test -p xtask prepare_root` 1/1, red with the
  skip disabled (`unchanged config touched build.rs`); smoke_install asserts the rerun skips
- [x] M10.3 base3 only + `context_tokens` per profile — verify: tests
  — harness: one agent `base3`, env `SAENGHARNESS_LLM_BASE_URL` (required) / `SAENGHARNESS_LLM_API_KEY` /
  `SAENGHARNESS_CONTEXT_TOKENS`, raw `--model`; bot: 3 variants = built-in profiles (`profile_env`,
  `api_model` strips stored prefixes until M10.4 migrates); `[profile_*] context_tokens`; red first: compile
  errors on the missing `context_tokens` / `api_model` / `profile_env`; harness 241 + lib 20, common llm 116 +
  llm_stream 17 + config_profiles 8, bot backends 38 / harness_models 15 / harness_result 11 /
  harness_rollover 27; S5.40 rewritten 1/1 16 ms, S10.2 1/1 0.06 s; `local` kept for rollover /
  budget / display; llama drops `timings_per_token`; degenerate kill on every variant
- [x] M10.4 resolver `profile_for(thread)` + migrate old harness threads (owner gate A,
  2026-10-25: 4a–4d + boot seed) — verify: renderer agreement test, smoke
- [x] M10.4a `bot::profiles::profile_for(cid)` (`profile.txt` alive, else `[harness]
  default_profile`, else first profile, else error naming the missing section); boot seed of
  `[provider_*]`/`[profile_*]` from old keys (deepseek, llamacpp, openai; skip unset) when none
  exist (`config::write::set_all`, one backup); effort as env `SAENGHARNESS_LLM_EFFORT` (not
  `--effort`: matches the other profile envs) sent as `reasoning_effort` — red: `E0432
  harness::run::EFFORT_ENV`, `E0432 bot::profiles`; harness providers 8/8, bot profiles 5/5
  0.01 s, S10.6 1/1 0.06 s, S10.1/S10.2/S10.4 3/3 0.06 s; `config_file` in `Env`/`Deps` moved
  to 4b (first use)
- [x] M10.4b `run_harness` uses `profile_for` (path from `Settings::config_file()`, not
  `Env`/`Deps`: one source, every rig and boot already loads Settings from it); one session
  `main`, one rollover state file; window = thread `local_ctx` budget else profile
  `context_tokens`; vision switch on every profile; old `backend.txt` / transcript /
  `pending_jobs` keys move to `harness` (resolved profile, fresh `main.json`, old session files
  kept) — red: "❌ ไม่พบ DEEPSEEK_API_KEY…", "❌ ยังไม่ได้ตั้งค่า `LLAMACPP_BASE_URL`…", left
  `llama-variant` vs right `harness`, pending `[("a","llama-variant"),…]`; backends/session/
  session_pending/harness_result/harness_models 89/89, harness_rollover 27/27 0.21 s, S10.7 +
  S10.6 2/2 2.39 s; harness smokes seed profiles via `profiles::seed` like boot. Until 4c/4d:
  dashboard harness model store + status label are key-based and unread by the turn; lead slot /
  eval target `openai-variant` run the resolved (default/first) profile, not z.ai
- [x] M10.4c renderers: `Profiles` (file reread, `[harness] default_profile` else boot value,
  `set_default`), `Models::profiles` / `harness_profile` / `set_thread_profile`; dashboard embed +
  select (pick writes the file default), `!model` show/pin/clear in harness threads, badge +
  thread name `name · model` (`LABEL_SEP` pass-through) — red: jobs badge left
  `[Harness][gpt-x][high]`; mutation `harness_profile` = `None` turned the dashboard, `!model`
  (left `…ค่า default ของ \`harness-name\`…`) and badge_pick (left `None`) tests red;
  profiles/dashboard/commands/backends/jobs green, S10.8 1/1 2.1 s. Retire of the old keys moved
  to 4d (lead, prompt_eval, work, kanban still name them; `Backends::run` refuses keys missing
  from `BACKENDS`)
- [x] M10.4d internal callers (lead, eval, work, azdo, kanban, balance, peak, memory chain) store
  profile names; SQL migration of old rows; `llama-variant` / `openai-variant` to
  `retired::KEYS`, `BACKENDS` shrinks, `Backends::run` maps old keys to `harness` — verify: tests
  red first, smoke. Done 2026-10-25 (gate A: one key `harness:<profile>`, local = profile
  `base_url` loopback/private). Red (mutation): no-op migration left `("llama-variant",
  "openai-variant","claude")` right `("harness:llamacpp","harness:openai","claude")`; session
  profile route off `assertion failed: store.set_backend(16, "harness:box")`; work fallback left
  `openai-variant` right `harness`. Green: lead/eval/session/kanban/work/profiles/backends/
  dashboard modules 468, lead_ui+commands 73, eval/wiring/harness/kanban_api 300, feature_usage
  7. Smokes S5.4 + S10.7 + S10.9 3/3 6.9 s. balance/peak: thread backend is always bare
  `harness`, no change. Follow-ups (not done): drop `harness::VARIANTS` / `variant` (wiring
  `harness_backends`, dashboard icons, `harness_models::choices`); memory observer chain reads
  provider keys from config, not the profile file
- [x] M10.4e (owner gate B, 2026-10-25) drop `harness::VARIANTS` / `variant` / `display_name`,
  `wiring::harness_backends`, `harness_models` (`choices`, `badge`, `DbStore`) + a migration
  dropping table `harness_models`; dashboard keeps only the profile branch — verify: tests red
  first, S10.8. Done 2026-10-25: every harness key resolves via `Models::backend_profile`
  (badge, resolve, peak, new thread). Red: harness resolve took `model.txt` `ignored` / source
  `thread` instead of `m-flash`; migration test left 1 right 0. Green: 11 touched modules 338 +
  migration 1; clippy clean. Smokes S5.5 + S5.9 + S8.17 (2) 4/4 11.0 s; S10.6-S10.8 + S9.17
  4/4 8.3 s
- [x] M10.4f memory observer chain reads `[provider_*]` first (docs/observer.md#api) — red:
  left `[(DeepSeek, "https://api.deepseek.com", "dk")]` right adds `pk` + Zai; green:
  observer_chain 17/17 1.09 s; S4.5 1/1 2.14 s (DeepSeek + `[provider_openai]` on openrouter)
- [x] M10.5 key entry: Discord modal or one-time LAN link (port 8767, 10 min TTL), probe
  `GET {base}/models` — verify: tests, live smoke. Done 2026-10-25: `bot::key_entry`
  (docs/harness.md#key-entry), `[harness] key_link_port`; saved key joins the global redactor.
  Red: redaction left `key=good-m10-5-modal` in the clear. Green: key_entry 11 + dispatch 27;
  S10.10 1/1 7.1 s (LAN `192.168.1.101:8767`, real llama.cpp probe). Unverified: real client
  click, real modal. Pre-existing red (not M10.5): `help::help_advertises_no_retired_command`
  (`llama-variant` in `assets/help.md`)
- [x] M10.6 unsupported-feature warning `⚠️ <provider>: <feature> not supported (HTTP n)`; on 400
  retry once without the field — verify: tests, smoke. Done: one warning per optional field
  (`extra_body` keys, `image input`), retry once with all stripped, 2nd 400 = error; provider via
  env `SAENGHARNESS_LLM_PROVIDER`; bot puts warnings above the reply. Harness agent_loop 8/8, bot
  filtered 83/83, S10.11 pass 2.4 s. Also fixed `session_pending` migration slicing (by step
  position; red since the DROP harness_models step)
- [x] M10.7 per-provider peak gate `peak`, `peak_mon..peak_sun = "HH:MM-HH:MM,..."` — verify: tests.
  Done: `Provider.peak: Option<Week>`; gate keys on the resolved provider; texts name provider +
  today's windows; boot `seed_peak` fills DeepSeek-URL providers Mon–Fri 08–11/13–17. common
  config_profiles 10/10, bot peak/profiles filtered 31/31, S5.6 pass 5.3 s
- [x] M10.8 dashboard panels (add / edit / remove profile) — verify: Discord smoke. Done
  2026-10-25: `bot::profile_panel` (docs/harness.md#profile-panel), ⚙️ `pp:open`; profile +
  provider add / edit / remove, keys via key_entry card; `config::write::apply` (one backup,
  checked by `profiles::parse`); multi-input `out::Modal`. Red: `bot::profile_panel` missing.
  Green: bot profile_panel 8, dashboard 74, router 21, commands 63, key_entry 11; common
  config_profiles; S10.12 1/1 2.7 s. Unverified: real client click, real modal typing
- [x] M10.9 docs + smokes, `xtask test --all`, `smoke --through M10` — verify: exit 0
  2026-10-25: `test --all` exit 0 (3512 passed, 0 failed, 130
  ignored, wall 119.9 s); smoke --through M10 exit 1: 114 ok, S9.1–S9.8 `todo` (owner
  only), 6 FAILED. Fixed: S9.21 (stale "nothing registered" vs on-disk `.claude-N` truth), S5.8 +
  S5.30 (env-only `DEEPSEEK_API_KEY`, now `.dev/config.toml` fallback), S10.5 split into
  S10.5/S10.13/S10.14 (one ref per row), S10.11 row repaired; all pass alone. Open: S10.5/13/14
  fail under `xtask smoke` (install relinks the running `xtask.exe`), M9 owner rows.
  Closed 2026-10-25 (owner gate A: S9.1–S9.8 are owner work, not a blocker): runner fix
  `smoke::free_built_exe` (rename the running image to `smoke-runner/`, copy back). Red: S10.15
  failed with a re-exec-from-copy runner (`cargo run` held `xtask.exe`). Green: xtask smoke unit
  14/14; S10.15 1/1 2.0 s; `smoke --through M10` 121 ok, 0 FAILED, 8 todo (S9.1–S9.8), exit 1
  only from those todo rows.

## Claude account failover (owner, 2026-10-25, gate A: copy the session `.jsonl`, resume)
- [x] F1 pre-open ping lands on the spare when main is over cap (goal a1) — verify: S9.28 —
  already ok 2026-10-25 (`~/.claude-2/projects/...-saengharness-ping-*`, none under `~/.claude`)
- [x] F2 `limit: Some(LimitDeps)` wired (goal a4) — verify: S9.29 — already ok 2026-10-25
- [x] F3 dashboard 📧 line `· ⭐ main` / `· spare`, button `Change Account` (goal a5) — verify:
  dashboard test red then green; S9.18 reads both back — red: `left: Some("Claude Account")`,
  spare line had no marker; green: 133/133 in claude_account + claude_main_account + dashboard;
  S9.18 1/1 4.6 s read back `· spare` + `Change Account`
- [x] F4 `Accounts::failover(channel, force)` + `ranked_spares` + `over_cap` + session `.jsonl`
  copy to the spare (goal a2/a3 core) — verify: `claude_main_account` failover tests red then
  green — red: 3 tests (`expect("moves")`, `left: None, right: Some(c2)`); green 51/51
- [x] F5 pinned thread over cap re-pinned before the turn + notice line (goal a2) — verify:
  `claude_run` test red then green; smoke S9.30 — red with the hook off (`left: [..\home\.claude]`,
  `right: [..\c2]`); green 52/52; S9.30 1/1 7.8 s, `.claude` to `.claude-2`, word recalled
- [x] F6 limit error mid-turn re-runs once on a spare, no spare = picker (goal a3) — verify:
  `session_limit` tests (replace the planned `jobs` test: the logic lives in `SessionLimit`)
  red then green; smoke S9.31 — red `left: 0, right: 2` / no card `left: 1, right: 0`; green
  45/45; S9.31 + S9.29 2/2 6.0 s; clippy clean

## Dashboard labels + account pages (owner, 2026-10-25, gate A + pages like My Computer)
- [x] D1 👤 click posted nothing: 23 accounts overflowed the 6000-byte embed (live log
  `embed at index 0 is invalid`); panel paged `account_ui::PAGE` = 8 with ◀ ▶ — verify:
  `claude_main_account::every_panel_page_fits_discords_limits_with_many_accounts` red then
  green; S9.18 — red `left: Err("embed at index 0 is invalid")`; green claude_ 274/274,
  commands 55/55; S9.18 2/2 8.7 s, 23 accounts posted as 3 pages, footer `หน้า n/3` read back
- [x] D2 button `Change Account` to `Claude Accounts`, D3 `Profiles` to `Harness Profiles` —
  verify: dashboard tests; S9.18 reads 👤 label — dashboard 55/55; S9.18 read `Claude Accounts`
- [x] D4 remove the two retired harness variant backend keys from source, tests, docs, install —
  verify: grep for both keys = 0 hits; changed test modules green — git grep (both spellings,
  case-insensitive, minus `HARNESS_OPENAI_*` provider config) 0 hits; 19 bot modules 483 tests
  green; clippy -D warnings clean; live smoke_profiles 3/3 (S10.7 PONG 1.7 s);
  migration steps M10.4b/M10.4d kept as empty strings (step count = stored schema version unchanged)
- [x] D5 retire the flat `[harness]` z.ai keys (owner gate A): boot `profiles::migrate_flat` moves
  them into `[provider_openai]` + `[profile_openai]` then removes them; repair never re-adds a
  `legacy::RETIRED` name; `openai_vision` renamed `[harness] vision` (old name read via
  `legacy::NAMES`); observer z.ai tier provider-only — verify: grep old names only in `legacy.rs`
  + migration docs; changed modules green; S10.6 boot migrates — bot profiles 11/11, backends
  38/38, common config_layers 7/7 + config_repair 15/15, memory observer_chain 17/17, harness
  providers 8/8 + tools_image 15/15; clippy -D warnings clean; smoke_profiles 3/3 (boot migrate
  0.07 s), smoke_memory_chain 1/1, S5.5 z.ai 9.8 s, S5.40, rollover stall 2/2; `.dev` migrated
  (flat keys gone, `[provider_openai]` present); smoke_lead / smoke_prompt_eval compile only
- [x] D6 default profiles live in `config.example.toml` (owner gate B): pairs deepseek / llamacpp
  / openai (keyless); repair re-adds a missing default pair every boot, never an embedded-only
  pair; `seed` / `migrate_flat` fill old keys into keyless defaults; hardcoded model constants
  gone. Deployed config gains missing default pairs / `api_key = ""` / `context_tokens` on next
  boot — verify: bot profiles 13/13, common config_ 80/80 (both new tests seen red first:
  `left: []`, `left: ["provider_mine.base_url", ...]`); clippy -D warnings clean;
  smoke_profiles 3/3 (`3 default profiles filled` 73.6 ms), smoke_harness_providers 4/4
  (S5.5 + S5.9, 16.7 s)
- [x] D7 owner caps: deepseek context 1000000 + output 384000, openai (GLM) 1000000 + 128000,
  llamacpp context 128000; new `[profile_<name>] max_output_tokens` sent as env
  `SAENGHARNESS_MAX_OUTPUT_TOKENS` = harness `max_tokens` guard — verify: red first (harness
  `left: 131072 right: 384000`, common `None` vs `Some(65536)`, bot env `left: None right:
  Some("2048")`); harness providers 9/9, common config_profiles 12/12, bot profiles 13/13,
  backends::harness_ 10/10; clippy -D warnings clean; S10.16 live 7.39 s (deepseek PONG 1.7 s,
  z.ai 5.7 s); S10.6 rerun 73.4 ms; `.dev` + installed config updated (root config has no
  profile sections, boot fills them)
- [x] D8 owner gate A (long jobs forgot context): `[claude]` rollover_tokens 150000, push 120000,
  cold_verbatim_turns 10, new `handoff_max_chars` 16000 + `seed_max_chars` 32000 (were fixed
  4000 / 8000 consts; both backends); `[harness]` rollover_tokens 400000 — verify: red first
  (`left: (160000, 45.0, 6) right: (160000, 45.0, 10)`); claude_ 275/275, rollover:: 54/54,
  harness_rollover:: 27/27 (fixtures 130_000 to 430_000), backends::harness_ 10/10; clippy -D
  warnings clean; S10.17 live 10.84 s (handoff stdin asks 1000 chars, seeded stdin 1635 chars,
  word kept); root + `.dev` config reshaped to example order (183 keys, values kept, backups
  `*.bak-20261025-170734`); installed config values set in place only (old exe, backup
  `.bak-20261026`; reshape waits for deploy)

## Token usage ledger (owner, 2026-10-26, gates A/C/C/A; ccusage `b40f511` pricing, MIT)
- [x] U1 ccusage pricing + cost to `crates/common/src/usage/` (embedded models.dev snapshot,
  fuzzy model match, tiered/long-context cost, 1h cache = input x2, MIT notice
  + `THIRD_PARTY_NOTICES.md`) — verify: tests red first, then green — done `1787cfa`:
  `usage_cost.rs` 15/15; S9.32 haiku 0.00638187 = CLI; fast multiplier not built (no model uses it)
- [x] U2 `[pricing.<model>]` overrides (USD per 1M; override beats table); defaults in
  `config.example.toml` (glm-5.3-flash/x, llama.cpp = 0) — verify: test; `check-config` exit 0
  — done: shape `[pricing_<name>] model = ...` (nested `[pricing.x]` breaks flatten/key gen);
  `config_pricing.rs` 5/5 (red: unresolved import); `config_` 85/85; check-config ok 166 keys;
  S9.32 via overrides 0.00638227 = CLI
- [x] U3 `TurnUsage` capture: claude usage + `total_cost_usd` delta, agy `r.usage` kept, harness
  `Finish` tokens — verify: fixture tests per backend — done: `bot::turn_usage::TurnUsage`
  `from_claude|from_agy|from_harness` + `cost`; claude `total_cost_usd` is per invocation (no
  delta); harness from `usage_totals(stderr)`; `turn_usage.rs` 4/4 (red: unresolved import
  `bot::turn_usage`); S9.32 `from_claude` cost 0.00638227 = CLI
- [x] U4 `turn_usage` table in bot.db, one row per turn from `Backends::run_on` (backend, model,
  effort, account, thread, repo, tokens, cost, ms, status); write failure = WARN — verify: test
  — done: `turn_usage::Ledger` + `Backends::with_ledger`/`stash_usage`/`record_usage`; harness
  model = turn's profile model; `ledger_` 4/4 (red: `cannot find type Ledger`); S5.1 row
  deepseek-v4-flash, 4 calls, 0.000468594 USD
- [x] U5 fill `registry_turns.tokens` + `experience.tokens` — verify: `report.rs` cache line test
  — done: `Row::token_record` (reuses `turn_token_record`) via `RunBackend::take_turn_tokens`
  into `FinishedTurn.tokens`; jobs test red `experience left: 0 right: 1`, then green; bot
  `ledger_|jobs::|memory_feed::|report::` 90/90; S4.4 haiku record cache_read 66657
- [x] U6 resolver `usage_report(Filter, group_by)` + one flag parser shared by CLI and Discord
  — verify: filter/group tests
  — done: `bot::usage_report::{parse, report}`; red `unresolved imports bot::usage_report::Group`,
  then 6/6; S9.32 reads a real haiku turn back via `here --by model` (0.00638227)
- [x] U7 `saengharness diag tokens [flags]` — verify: CLI test
  — done: `diag_tokens` + shared `usage_report::render`; red `unrecognized subcommand 'tokens'`,
  then diag_cli 8/8; S9.32 runs the built binary (`$0.0064`); chrono moved to root deps
- [x] U8 `!tokens [flags]` / `!tokens here` (alias `!token`); old `!usage` code removed, `!usage`
  replies with a notice pointing to `!tokens`, `!balance`, dashboard usage button — verify:
  dispatch tests
  — done: `Commands.ledger`, `retired::USAGE`; removed `Commands::usage`, `balance::usage_report`,
  `JobControl::usage_report`; red E0425 `retired::USAGE` / E0560 `ledger`; commands+balance+explorer
  73/73; smoke S5.22 5/5 (6.1 s) posts `!usage` + `!tokens`
- [x] U9 dashboard field today / 7 days from the resolver — verify: test it equals `!tokens` (usage_dashboard 24/24; smoke S8.6 live 3.8 s)
- [x] U10 smoke `tests/smoke_turn_usage.rs` + smoke-checks S9.x rows — verify: live run
  — done: S9.32 `smoke_turn_usage` (CLI cost, ledger, `diag tokens`), S5.22 posts `!tokens`,
  S8.6 reads the dashboard `Tokens` field back from Discord
- [x] U11 docs: `docs/token-usage.md`, `docs/config.md`, README row
  — done: README row final; config.md `[pricing_*]` (U2)

## Discord display language (owner, 2026-10-26, gate A: `t!(th:, en:)` pairs, phased + check-lang)
- [x] L1.1 `bot::i18n` (`Lang`, `t!`, `ui_lang` table, `UI_LANG` config, boot `load`) — verify: `crates/bot/tests/i18n.rs` 5/5, red first E0432
- [x] L1.2 progress card + job_phase + watch lines + dashboard + idle note on `t!` — verify: filters dashboard/progress/job_phase/watch/jobs::/prompt_eval/i18n/idle_restart/live_progress/backend_switch green (English-asserting tests pinned `scoped(En)`)
- [x] L1.3 🌐 dashboard toggle — verify: `dashboard::lang_click_switches_later_renders_and_persists` (red by mutation `left: Th, right: En`); live S9.35 3.1 s
- [x] L1.4 `cargo xtask check-lang` + baseline + pre-commit — verify: 3 unit tests, mutation red `[2, 4]`
- [x] L2 convert the rest of `xtask/lang-baseline.txt` in groups (`check-lang --list crates/bot/src/`) — verify: baseline rows removed, per-group tests pinned. Done 2026-10-31: batches 1–6 (S11.85–S11.90), `check-lang ok: 0 baselined site(s)`, baseline holds only its header ([i18n](i18n.md#phases))

## Harness provider → model → effort dashboard (2026-10-26)
- [x] P1 `[provider_*] efforts` / `last_profile` parsed — verify: `config_profiles::provider_efforts_split_on_commas_and_last_profile_reads_trimmed` ok
- [x] P2 `Profiles::set_provider`, `set_default` writes `last_profile`, `set_effort` checks provider efforts — verify: `profiles::a_provider_pick_restores_its_last_profile_else_its_first` ok
- [x] P3 dashboard 🤖 `provider:<name>` options, 🧮 per provider, ⚡ only with efforts — verify: `cargo test -p bot --test all -- dashboard:: profiles::` 76 passed (new tests red first: `left: ["harness", "glm53", "__default__"] right: ["provider:zai", "glm53"]`)
- [x] P4 `config.example.toml` cc efforts + `cc_fable` / `cc_sonnet` / `cc_haiku`; docs dashboard/harness/config — verify: `profiles::repair_adds_the_default_pairs...` ok, common 314 passed
- [x] P5 live S10.8 — verify: smoke passed 12.22 s on the test channel; unverified: a real client click

## Harness tool lines name their targets (owner, 2026-10-26, gate B: preview per tool + width 200)
- [x] H1 `harness_preview` per tool (read_files paths+ranges, edit_files files+counts, code_search/glob cwd, todos, ask_user, skill, memory), `edit_files` paths counted as modified, `TOOL_WIDTH` 110 -> 200 — verify: `progress_harness::tool_lines_name_their_targets`, `long_tool_line_keeps_200_chars` red first (`missing "read_files a.rs, b.rs:140+120"`, `left: 12 right: 200`), then `progress_` 83 passed
- [x] H2 live S10.18 asserts a `read_files seed.txt` line — verify: smoke passed 5.5 s, lines `🔧 read_files seed.txt`, `🔧 write_file smoke.txt`

## Retire top-level DEEPSEEK_API_KEY (owner, 2026-10-26: value moves into `[provider_deepseek] api_key`)
- [x] D1 `legacy::RETIRED_DEEPSEEK`, repair never adds it, `config.example.toml` line gone — verify: `config_repair::retired_names_are_never_added_back` ok, `check-config` ok 170 keys
- [x] D2 boot `profiles::seed` reads the flat line from the file, always overwrites `[provider_deepseek] api_key`, deletes the line; `profiles::deepseek_key` (first keyed provider on `api.deepseek.com`) — verify: `profiles::` 17 passed (new tests red first: stub returned `""`)
- [x] D3 `!balance` reads `deepseek_key` per report (`Balance::from_config`), observer no flat fallback, `backends::DEEPSEEK_KEY` gone — verify: `balance::` 6, `observer_chain` 17, `backends::` 41, `harness_rollover` 27 passed (env stripped of the hosting turn's `SAENGHARNESS_*`)
- [x] D4 smokes read the key via `tests/dev_keys.rs` — verify: live S4.5 4.5 s, S5.6, S10.6, S10.7, S10.18 8.0 s passed

## Harness thread keeps its profile (owner bug 2026-10-27, thread TH02)
- [x] T1 first non-ping turn on bare `harness` pins the resolved profile in `profile.txt` — verify: `backends::a_thread_keeps_the_profile_its_first_turn_ran_after_the_default_changes` red first (`profile.txt` NotFound), then `backends::` 46, harness_rollover 27, jobs 64, dashboard 83, profiles 23, lead 140, prompt_eval 124 passed; live S10.18 6.1 s `thread pin: deepseek`
- [x] T2 agy turn pins its first model/effort (`gemini_model.txt` / `gemini_effort.txt`, `SOURCE_PIN`) — verify: `model_resolve::agy_thread_pins_its_first_model_and_effort` red first (`left: None right: Some("gemini-3.8-flash")`), model_resolve 15, agy 89, dashboard 83, model_pick 12, session 139, kanban 65 passed; live S10.19 12.6 s `thread pin: gemini-3.8-flash / medium`

## Fewer harness tools (owner plan A1, 2026-10-27)
- [x] A1.1 one nested-repo rule for every file tool (`ignore::{is_repo_root, enter_dir, nested_repos}`) — verify: tools_listing/tools_exec/tools_files nested tests red first, live S11.9 0.8 s
- [x] A1.2 cut 9 tools (edit_files, list_directory, tree, task_stop, list_agents, suggest_followups, exit_plan_mode, view_image, send_user_file); images in `read_files`; `<suggest_followups>` / `<send_file>` answer markers; plan approval via `ask_user` — verify: description+schema chars 25,673 -> 15,161; harness 271, bot filters 133, claude_stream 37 passed; local smokes 8/8; live S5.19 (5/6, 1 model reply without block), S5.21 x2, S5.38, S11.5, S11.7 green
- [x] A1.3 top-level `<followups>{"followups":[...]}</followups>` read + stripped — verify: `claude_stream::followups_object_inside_top_level_followups_tag` red first (block left in text), green after

## pre-commit gate — tests pass + coverage 80% (owner, 2026-10-28, policy B)
Commit-staged `.rs` sources (A/M, outside `tests/`) must pass their package's tests and keep
its line coverage at >= 80% (`cargo llvm-cov`); deletions never count; strict 80, no baseline.
- [x] G1 `cargo xtask check-tests-pass` (rate + coverage parse, gate, MERGE_HEAD/no-source/no-manifest skips) + unit tests + smoke `tests_pass_gate_...` + docs — verify: `cargo test -p xtask check_tests_pass` 11 ok, smoke S10.28 live ok (4.8 s; commit b37f856)
- [x] G2 arm `.githooks/pre-commit` (8th check) + adapt smoke test 1 fixtures to the gate + docs/README/AGENTS — verify: smoke_git_hooks 5/5 ok serialized 115.8 s on the armed chain (S10.29)
- [x] G3 verify every package through the real gate (marker-staged src + `cargo xtask check-tests-pass`, host `SAENGHARNESS_*`/`HARNESS_*` env scrubbed) — verify: 6/6 `check-tests-pass ok`:
  xtask 144/144 (100%) 89.7% · memory 275/275 88.4% · harness 315/315 88.3% · common 473/473 87.9%
  · bot 2601/2601 85.7% (needed the G5 4 GB cap) · saengharness 61/61 87.9% (after G4 + the root_cli
  and builtin_seams test commits, 2026-10-28)
- [x] G4 fix the serial-only gate failure (common bot-job release test, `pids` line behind the libtest prefix) — verify: serial repro `no old in ""` 59.5 s → ok 0.67 s; smoke S9.39 live ok; `check-tests-pass ok: common pass 473/473 (100%), line coverage 87.9%`
- [x] G5 cov_limits memory cap 1 GB → 4 GB (1 GB crashed rustc on the instrumented `bot`, exit 0xc0000409; uncapped run succeeded) — verify: xtask 149/149 unit tests; smoke_git_hooks 6/6; gate re-run on bot/root below
- [x] G6 pre-commit `check-author`: commits only from the owner's address (author + committer via `git var`, local config override removed same day) — verify: 4 unit tests, `xtask` 149/149; smoke_git_hooks::pre_commit_takes_only_the_owners_email live (owner commit ok, intruder refused)

## Goal loop — Antigravity `/goal` stop-hook port (owner, 2026-10-28, option A)
The owner's two reports: `!goal set` → confirm did nothing (no turn started), and the bot never
kept working toward the goal (it asked back instead). Both halves of the IDE command now exist.
- [x] L1 store: `loop`/`continuations`/`loop_cap` columns (`goal::LOOP_SCHEMA` migration step),
  `start_loop`/`stop_loop`/`bump_continuation`, `Goal::complete`, `goal::loop_step` — verify:
  `cargo test -p bot --test all -- goal` 67 passed (new: `goal::the_loop_starts_only_on_a_confirmed_goal_and_counts_its_turns`,
  `goal::a_looping_goal_caps_at_the_cap_it_started_with`, `goal::loop_step_continues_only_while_items_are_open`)
- [x] L2 confirm starts the loop and the first turn (`goal_ui::Click.start` → the router's
  `Turn`, `!goal go`), card/reply/block read one loop label — verify: `goal_ui::confirm_starts_the_loop_and_returns_the_first_turn`,
  `goal_ui::the_card_and_the_inject_block_read_the_same_loop_state`,
  `router::a_goal_card_click_reaches_the_store_owner_only_and_repaints_the_card`,
  `commands::goal_go_starts_the_loop_and_goal_stop_ends_it`
- [x] L3 `jobs::advance_goal` chains turns (pause on asks/gate, stop on done/cap) +
  `SAENGHARNESS_GOAL_CONTINUATIONS` 30 (1..=500) — verify: `jobs::a_goal_loop_chains_the_next_turn_and_stops_when_the_items_are_met`,
  `jobs::a_goal_loop_pauses_when_the_turn_asks_the_owner`, `jobs::a_goal_loop_stops_at_its_cap`
- [x] L4 live smoke S6.18 on real git + SQLite — verify: `smoke_goal::the_goal_loop_chains_turns_and_survives_a_restart`
  passed 0.19 s (loop start, count, chained prompt, restart, done)

## Job 212d4c5e — lead extra repo

- [x] Trace original repo scope and resume existing worktree — verified against job record and Git worktree `2026-11-19-152752`.
- [x] Lock one additional repo per enabled lead session; route dispatches to it without rebinding the lead — `lead_loop::` 62 passed (5.96 s) on 2026-11-19; `cargo check --workspace --all-targets` 0 errors; `lead_add_repo` host tool pinned by `harness_builtins::lead_repo_tool_answers_a_lead_turn_only_and_rejects_a_stale_scope`.
- [x] Give the lead recovery instructions on sub repo-scope failure — verified by `blocked_sub_report_reaches_anvil_lead_with_repo_tool_instructions`.
- [x] Lead dispatch sub-agent cards — regression red (`no LeadCard`), then green; `live_progress_sub_agents::` 12 passed, `lead_loop::` 62 passed, fmt clean, `cargo check --workspace --all-targets` clean.
- [x] Live smoke S7.1 (lead worker cards) and S11.197 (extra checkout) — ran 2026-11-19 with the owner's `.dev/config.toml` in the worktree: S7.1 45.4 s (2 parallel subs 0.1-14.8 s + review 14.9-43.9 s, both worker cards read back from the test channel, `live.cards()` empty after), S11.197 22.1 s (real `lead_add_repo`, files only in the extra checkout, primary untouched, toggle clears). Smoke-side fixes: `rt.enter()` before `Twilight::new`, case-insensitive card title,  slot lines assert `sub หลัก:` because the resolver now prints the label.

## `!work` full auto (owner 2026-11-20)

- [x] Auto-only daily-work loop: read the card (title, repro steps, system info, acceptance
  criteria, description, card + parent comments) → state `In Progress` → implement → commit + push
  → `--no-ff` merge into the base and push it → commit hyperlink under Related Work → state `Code
  Review`; then watch the card (`Done` ends it, `Impediment` runs another round up to
  `max_attempts`); creator allow-list `AZDO_AUTO_CREATOR` —
  verify: `cargo test -p bot --test all daily_work::` 87 passed (2.6 s), live smoke S8.25
  `smoke_work::work_auto_takes_a_card_to_code_review` 8.05 s (real git clone + bare origin + fake
  AzDO over HTTP + real Discord test channel: `In Progress` → `Code Review` PATCHes, commit link
  ending in the sha, merge on `origin/main`, clone back on `main` and clean, 3 channel + 6 thread
  messages read back and deleted), S8.1 rerun 1.72 s
- [x] The plan/approve/replan steps, their card, buttons and `AWAITING_APPROVAL`/`IMPLEMENTED`
  statuses are gone — verify: no `approve` arm in `handle_command`, no `work:` click arm in
  `router/clicks.rs`, the plan/approve tests removed
- [x] Bug the live smoke caught: the card's thread id was never stored (the row was upserted after
  `thread_of`, so `patch` hit a missing row) — fixed by upserting first; the unit test now asserts
  `row.thread_id.is_some()`

## `!auto` follow-ups drive the main task to a close (ROADMAP4, owner approved 2026-11-24 gate A: both layers, defaults D2–D6; folded into [auto-chip](auto-chip.md#roadmap4-2026-11-24-closed-the-file-is-gone), ROADMAP4.md deleted 2026-11-24)

- [x] R4.M1 harness `FOLLOWUPS` bullet rewritten (`crates/harness/src/prompt.rs`): ready-or-how-to-fill, no owner-only action, no done/declined re-offer, no conflicting pair, main-task only, skipped work → `docs/` then dropped — verify: `crates/harness/tests/system_prompt.rs` asserts the clauses; prompt-eval row — done 2026-11-24: `system_prompt::no_knowledge_files_means_no_block_and_git_tags_still_render` asserts 13 clauses + `then nice-to-have` gone (red on the old bullet: `followups bullet not under ask_user`, green after); bullet text verbatim in docs/harness.md#followups; live smoke S11.246 written, not green: DeepSeek `Insufficient Balance`
- [x] R4.M2 `auto_chip` ledger `auto_chip_seen` + drop classes `owner_action` (card) / `seen` (dropped) / conditional pair (card) in `decide` — verify: `crates/bot/tests/auto_chip.rs` tables, `jobs::auto_mode_cards_an_owner_action_chip_and_drops_a_repeat`, smoke `smoke_auto_chip::a_repeated_chip_is_not_queued_twice`
- [x] R4.M3 `auto_chip::next_prompt` carries the chain ledger + document-then-drop rule + "run the changed file's own test before done" (goal loop shares) — verify: `auto_chip::next_prompt_names_the_chain_ledger`, S11.227 reads it back. Done 2026-11-24: `ledger_block` / `LEDGER_RULE` / `LEDGER_MAX` = 20, `next_prompt(base, chips, ledger)`, both `jobs.rs` call sites read `auto_chip::seen`; `cards::multi_prompt(.., false)` + D5 line; tests `auto_chip::next_prompt_names_the_chain_ledger`, `jobs::auto_mode_batches_carry_the_chain_ledger` green; S11.227 live 19.7 s (batch 2 reads `docs (queued); store (queued)` back)
- [x] R4.M4 `Stop::Stale(k)` after `auto_chip_stale_batches` (default 3) empty batches; key in `config.example.toml` + `keys::` — verify: `auto_chip::the_chain_stops_after_k_empty_batches`, jobs seam test, smoke. Skipped (owner gate A 2026-11-24): after M2 an empty-after-filter batch stops the chain on that finish (`OwnerOnly` / `Repeats` / `OnlyForbidden`), so k empty batches can never accumulate; no key, no `Stop::Stale`; noted in auto-chip.md §Not here
- [x] R4.M5 docs: auto-chip.md (Ledger, Dropped chips, Stale stop), harness.md#followups, goal.md, config.md, smoke-checks rows; ROADMAP4 outcome folded into auto-chip.md and the file deleted — done 2026-11-24: auto-chip.md §Ledger / §Dropped chips / §Ledger block (M2, M3), §Not here (no stale stop), §ROADMAP4 (evidence E1–E7, D1–D6, milestone → smoke map); harness.md#followups + goal.md point at it; no config.md change (no new key); S11.247 live green 16.2 s (prompts `["smoke S11.247: work", "Chase the 36 bullets"]`, `Repeats` line read back), S11.246 still not green (DeepSeek balance); ROADMAP4.md deleted

## Open work — per-model system prompt files, Anvil (owner 2026-12-07, design approved rev 2: docs/designs/model-system-prompts.md, branch 2026-12-07-224558)
- [x] W1 harness prepends `SAENGHARNESS_SYSTEM_PROMPT_FILE` with a highest-priority header + closing reminder (D5) — verify: `cargo test -p harness --test all system_prompt`. Done 2026-12-07: reviewer pass, `a51ceaf`.
- [x] W2 embed `assets/system-prompts/*.md` at build, `[anvil] system_prompt` resolver, thread pin, turn env (D1, D2, D4) — verify: `cargo test -p bot --test all system_prompts backends`. Done 2026-12-07: system_prompts 9, config_picks 7, backends 165 passed; reviewer pass; `3cdf25a`. Test seam: `system_prompts::set_embedded_for_thread`.
- [x] W3 dashboard select + embed line (D3) — verify: `cargo test -p bot --test all dashboard`. Done 2026-12-07: dashboard 106, system_prompts 11 passed; reviewer pass. Open: no live Discord click; no real `.md` file built in yet (owner adds `GLM-5.3-Flash.md`, then `cargo xtask install`).

## Open work — orchestrator unattended approvals (owner 2026-12-03, design approved: docs/designs/task-unattended-approvals.md)

- [x] W1 `[orchestrator] bypass_approval_wait` (default on): `keys::ORCHESTRATOR_BYPASS_APPROVAL_WAIT` read per Anvil turn, `backends::harness_turn` hands `harness::approval_env` the `unattended` mode for an owner turn that runs the orchestrator role, `false` restores today's approval cards; the embedded role text and the `role-orchestrator` skill name the Git form and the not-run rule (no card, an ungranted action does not run, nothing is granted) — verify: `cargo test -p bot --test all backends::approval_env_reaches_the_harness_per_turn_kind && cargo test -p bot --test all approval_card::approval_env_is_attended_only_for_owner_and_browser_turns`. Verified 2026-12-10 on main `e1e8f4d`: `backends::approval_env_reaches_the_harness_per_turn_kind` 1 passed, `bot --test all approval_card` 22 passed.

## Open work — output-limit one retry (owner 2026-12-02, design proposed: docs/designs/output-limit-retry.md, handoff: handoff.md — another session implements, work not started)
- [x] OL.1 `common::llm::recovery`: `retry_cap(guards)` + `MAX_OUTPUT_LIMIT_RECOVERIES = 1`, `MAX_RECOVERIES = 3` moved here, `is_retryable` delegates; unit tests updated plus `an_output_limit_gets_one_continuation_and_guards_stay_final` — verify: `cargo test -p common recovery`. Verified 2026-12-10: 9 passed.
- [x] OL.2 `harness::run` recovery block: per-source cap replaces the single `streak >= MAX_RECOVERIES` check, so one `output-limit` continuation runs before the give-up log; `give_up_log` wording follows `is_retryable` — verify: `cargo test -p harness --test agent_loop output_limit` (target is `--test all`). Verified 2026-12-10: `harness --test all agent_loop` 52 passed.
- [x] OL.3 `harness/tests/agent_loop.rs`: `a_reasoning_only_stream_recovers_once` (reasoning-only stop then `DONE`: answer `DONE`, one `error` event `source: "output-limit"`, 2 requests) and `a_second_reasoning_only_stream_gives_up` (2 requests, output-limit sentence in the run error) — verify: `cargo test -p harness --test agent_loop output_limit`. Verified 2026-12-10: `harness --test all reasoning_only_stream` 2 passed.
- [x] OL.4 docs in the same change: `docs/llm.md` (`is_retryable` bullet, "guard trips are final"), `docs/harness.md` (recovery list), new `docs/agent-lessons.md` entry — verify: the three docs carry the change. Verified 2026-12-10: `docs/llm.md:148`, `docs/harness.md:95`, `docs/agent-lessons.md:589`.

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

## Open work — `!work` thread duplicates (2026-12-10)
- [x] WD1 `Work::hook_fix_round` (`crates/bot/src/work.rs`) still `say`s the fix-turn reply after `self.turn`, which the job already posted ([lesson](agent-lessons.md#work-thread-showed-every-llm-reply-twice-2026-12-10)): use `turn_posted` and say only when not posted — verify: a `daily_work` test with a `start_job` host and a hook rejection, `cargo test -p bot --test all daily_work`. Done 2026-12-10: `turn_posted`, `say` only when `!posted`; test `a_job_path_hook_fix_reply_is_not_reposted_by_the_work_loop` (`HookJobHost`); `daily_work` 271 passed.
