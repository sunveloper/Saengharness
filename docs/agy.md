# agy backend

Retired 2026-12-02: the `agy` backend is in no list, `/agy/v1` is not served and a turn on it
refuses with `Gemini (agy) is disabled` (`crates/bot/src/backends/agy_turn.rs`). This page keeps
the retained, unreachable code under `crates/bot/src/agy/` documented; its own tests still run.

- Where: `crates/bot/src/agy.rs` + `crates/bot/src/agy/{profile,run,stream,watch}.rs` + `agy/acp.rs` (ACP client for the planned `agy acp` backend, below) (profile, watch, run loop, tool dirs, lounge context, global-rules sync for the agy target).
- Scope (M3.6): pure logic, argv/stdin/env build, the turn loop on `runner::run_cli`. No progress watchdog (M3.3), no Discord, no model resolve (caller passes flags + badge).
- Tests: `crates/bot/tests/agy_{profile,stream,watch,run,turn}.rs` (64); fixtures `tests/fixtures/agy/{stream_turn1.txt,transcript.jsonl}`.

## Settings (`AgySettings::from_settings(&Settings)`)
- `AGY_COMMAND` trimmed, blank = `None`; `AGY_TIMEOUT_MS` default 3 600 000, floor 1000; `[saengharness] global_rules_sync` (`SAENGHARNESS_GLOBAL_RULES_SYNC`) default true. Explanations: [config](config.md#agy-settings-botagyagysettingsfrom_settings).

## Spawn inputs (`agy.rs`)
- `resolve_agy_command(configured, exe_dir, home) -> Option<String>` = `ProgramInputs.agy_command`. Order: `AGY_COMMAND` as-is (even missing: spawn layer reports `NotFound`), `<exe dir>\agy.exe`, `~\AppData\Local\agy\bin\agy.exe`, `~\.local\bin\agy.exe`; nothing found = `None` = PATH search in `common::process::program`. `BINARY_NAME` = `agy.exe` (Windows) / `agy`.
- `build_args(timeout_ms, flags, conversation_id) -> Vec<String>` (args after the exe): `--input-format stream-json --output-format stream-json --print-timeout <print_timeout_arg> --dangerously-skip-permissions <flags> [--conversation <id>]`. Never `--continue` (takes the newest conversation machine-wide).
- `print_timeout_arg(ms)` = `runner::tool_timeout_ms(ms)` (cap `runner::TOOL_TIMEOUT_CAP_MS` 600 000) `/1000` + `s`.
- `stdin_line(prompt)` = one line `{"event":"user","message":{"content":..}}\n`, raw UTF-8 (compact JSON).
- `full_prompt(lounge, prompt)` = `format_lounge_context(lounge)` + prompt. Lounge block = last `LOUNGE_CONTEXT_LIMIT` (10) entries as `[label|agent|agy] message|msg`, "" when none. Session memory for a new conversation: M4, not here.
- `extra_env(lounge_url)` = `[("SAENGHARNESS_LOUNGE_URL", url)]`.

## Profile (`agy/profile.rs`)
- `MODELS`: `gemini-3.8-flash` (efforts low/medium/high), `Gemini 4 Argon` (no efforts). `DEFAULT_EFFORT` = `medium`; `DEFAULT_OPTION` = `__default__` (select value for "no model").
- `Profile`: `model()`, `effort(model)`, `set_model(..) -> Result<String, ProfileError>`, `set_effort(effort, model)`, `cli_flags(thread_model, fallback, thread_effort) -> (flags, badge)` (model: thread, else profile, else fallback; badge `{label}` or `{label}·{effort}`), `summary()`, `from_json`/`to_json`.
- Storage: SQLite row, `profile::SCHEMA` (`agy_profile`, single row `id = 1`, `body` JSON); `load(&Connection)` (missing/bad row = default), `save(&Connection, &Profile)` upsert.
- `ProfileError` messages: `unknown Gemini model: 'x'`, `effort 'e' is not valid for 'm'` / `None`.
- `lower_effort(model, effort)`: one rung down, `None` at the bottom or for a model without a ladder.
- Dashboard: `dashboard_selects(&Profile) -> DashboardSelects{model_placeholder, model_default, effort: Option<EffortSelect>}`; placeholders `♊ Gemini Model (ปัจจุบัน: {label})`, `🎚️ Gemini Effort ({label}: {effort})`. One resolver: renderers read `Profile`, never the JSON.

## Output parsing (`agy/stream.rs`)
- `parse_stream_result(stdout, stderr) -> StreamResult{text, usage, conversation_id}`; `parse_result` = text only.
- Text: `result` event: trimmed `response`, else `⚠️ Gemini error: {error}`, else `NO_REPLY`. No `result` (run cut): streamed `agent_response` `text_delta`s, else `⚠️ Gemini error:\n{stderr}`, else raw stdout, else `NO_REPLY`.
- Usage = sum of `step_update.usage` over DONE steps, on every text path; `None` when no DONE step carried usage. Never `result.usage`: it is cumulative per conversation (it would double-count from turn 2). Test: `agy_stream.rs` turn-2 figure.
- Conversation id: `init` event, overridden by a non-empty `result.conversation_id`.
- Torn/blank/non-object lines are skipped (`objects`).
- Transcript: `transcript_path(brain, id)` = `<brain>/<id>/.system_generated/logs/transcript_full.jsonl`; never `transcript.jsonl` (cuts entries over ~4 KiB). `read_transcript` skips torn lines, missing file = empty.

## Stall watch (`agy/watch.rs`)
- Why: after a 503 agy retries itself; the reply lands in the transcript, no `result` is streamed, agy never exits.
- `StallWatch::new(brain_dir)`: `deliver_after_s` 15, `give_up_after_s` 90, `max_errors` 3 (pub fields). `default_brain_dir(home)` = `~/.gemini/antigravity-cli/brain`.
- `observe(stdout, now) -> Option<Verdict>` per progress tick (`now` monotonic seconds); `None` once a `result` event is in stdout or before an `init` id. `observe_entries(stdout_len, entries, now)` = pure core.
- Only entries after the last `USER_INPUT` count. Progress = (stdout len, turn entry count) change; resets the quiet clock.
- `Retry(detail)`: last entry is `ERROR_MESSAGE` and (errors >= 3 or streak >= 90 s); detail = `error`, else `content`, else `unknown error`. A non-error entry resets the streak.
- `Deliver(text)`: an error seen this turn, last entry `PLANNER_RESPONSE` with content and no `tool_calls`, quiet >= 15 s.

## Run loop (`after_run`, `MAX_ATTEMPTS` = 2)
- `after_run(verdict, attempt, flags) -> AfterRun`: no verdict = `Done` (use parsed text); `Deliver` = kill agy, use text; `Retry` on attempt 0 with a lower rung = `Retry{flags (--effort replaced), badge "{label}·{lower} (ลด effort จาก {effort} หลัง error)"}`; otherwise `Fail("⚠️ Gemini error: {detail}")`.
- Conversation id file `CONVERSATION_FILE` = `agy_conversation_id.txt` in the session dir: `read_conversation_id` (BOM-tolerant, blank = None), `save_conversation_id` (no BOM, no newline) after every run, `forget_conversation` when `should_forget_conversation(text, id)` (text starts with `⚠️ Gemini error:`, id present, lowercased text has `conversation`).

## Turn (`agy/run.rs`)
- `run_turn_cli(&Turn, &JobProcs, brain_dir, on_badge) -> Result<Reply, RunError>`: blocking (`spawn_blocking`). Each attempt = `run_cli(run_spec(..), procs, StallHooks)`. `run_turn(turn, on_badge, run)` = same loop, runner injected (tests).
- Caller builds `Turn`: `inputs.agy_command` (`resolve_agy_command`), `flags`/`badge` (`Profile::cli_flags` on the resolved pair), `conversation_id` (`read_conversation_id`; None = new conversation: caller runs `sync_global_rules` and adds session memory before `stdin = stdin_line(full_prompt(..))`), `env` = `cli_env(vars, &extra_env(lounge_url), extra_path, show)`.
- `run_spec`: `Program::Agy`, `build_args`, cwd = session dir, stdin, `display_name` `Gemini`, `INSTALL_HINT`, `kill_on_degenerate` false.
- Per attempt: `on_badge(badge)` when non-empty, parse, save a seen conversation id, add usage, then `after_run`: `Done` = parsed text, forget the id when `should_forget_conversation(text, parsed id)`; `Deliver`/`Fail` = that text (no forget check); `Retry` = rerun with lowered flags/badge, resuming the conversation the stalled run opened.
- `Reply{text, usage, badge, conversation_id}`: usage = DONE-step sum over all attempts. Caller records it on the job.
- `StallHooks::on_poll`: whole stdout file -> `StallWatch::observe(stdout, tick.elapsed)`; verdict = `runner::Verdict::Kill("agy stall: ..")`, kept in `.verdict`.
- `tool_dirs(roots, windows_dir)` / `tool_dirs_from_env()`: first `<root>\Git\usr\bin` with `grep.exe` (roots `%ProgramFiles%`, `%ProgramFiles(x86)%`, `%LOCALAPPDATA%\Programs`) + `%SystemRoot%\System32\WindowsPowerShell\v1.0` with `powershell.exe`; PATH-separator joined. Pass it as `extra_path` to `cli_env`.

## Backend key `agy`
- Key **`agy`**, label **Gemini** (Anvil spec step 2, owner 2026-11-05; was `gemini`; the
  label, the `/agy` trigger, `~/.gemini/GEMINI.md`, the `gemini-subagent` MCP server and the
  model ids keep their names). Const `model_resolve::AGY`; old key `agy::OLD_KEY`, read, never
  written: `thread_naming::ALIASES` (`backend.txt`, transcript rows), `harness::canonical_key`
  (`Backends::run`, `!backend gemini`), `prompt_eval::canonical_backend` (eval,
  `[azdo] backend`, a `[saengharness] backend = "gemini"` in config), `dispatch::match_shorthand`
  (`!gemini` and typos), `Models::resolve` (old `gemini_model` / `gemini_effort` thread pins,
  read while no `agy_model` pin exists). Backfill: `lib.rs` `AGY_BACKFILL`, the last
  `bot::MIGRATIONS` step: `transcript`, `pending_jobs`, `turn_usage`, `kanban_boards`,
  `kanban_cards`, `lead` (3 slots; table now inert), `eval_state` `target` / `judge` JSON fields, and
  `feature_usage` `backend:gemini` merged into `backend:agy`, once; INFO `store: migrated` carries
  `rows`. Not rewritten: `backend.txt`, the pin files, `short:gemini` usage rows, memory
  `experience` / `continuity` history (labels only). `install.ps1` offers `anvil`, `claude`,
  `agy` and writes an old saved `harness` / `gemini` answer as the new key. Tests
  `bot/agy_rename`; smoke S11.135 (backfill on a snapshot of the installed db).

## Global rules sync
- `sync_global_rules(enabled, payload, target)`; `target` = `global_rules_target(home)` = `~/.gemini/GEMINI.md`. Call on a new conversation only.
- Gate off or empty payload: no write, false. Identical content (`payload + "\n"`): no rewrite, true. A file not starting with `GLOBAL_RULES_MARKER` (`<!-- PAYLOAD`) is copied to `GEMINI.md.bak` once. Write `GEMINI.md.tmp` then rename, no BOM. I/O error: false, logged at warn.

## ACP client (`agy/acp.rs`)
Design: [agy-acp-backend](designs/agy-acp-backend.md). Not wired yet (TODO W2): no backend calls it.
- `AcpClient<W: Write>::new(reader: impl BufRead + Send + 'static, writer)`: JSON-RPC 2.0, one JSON object per line. The reader runs on its own thread (`agy-acp-reader`) feeding an mpsc channel, so `prompt` can time out. Non-JSON lines are skipped (debug log).
- `initialize()`: `{protocolVersion: 1, clientInfo: {name: "saengharness", version}, clientCapabilities: {fs: {readTextFile: false, writeTextFile: false}, terminal: false}}`. Fills `InitInfo {load_session (agentCapabilities.loadSession), resume (sessionCapabilities.resume present), auth_methods, agent_version}`. CLI 1.5 offers its full model list to any client that sends `clientInfo` (1.4 only to `zed`, per openbot).
- `open_session(cwd, saved)`: saved id + `resume` advertised = `session/resume`, else `loadSession` = `session/load`; params `{sessionId, cwd, mcpServers: []}`. Any error other than `authRequired` = WARN, then `session/new {cwd, mcpServers: []}`. `AcpSession {id, reopened, models, current_model, model_config_id}`: models from the `configOptions` entry with `category: "model"` (`value`/`name`, `currentValue`, `id` = config id for `session/set_config_option`), else `models.availableModels[]` (`modelId`/`name`, `currentModelId`; set via `session/set_model`). CLI order kept (best first). `SESSION_FILE` = `agy_acp_session.txt` (W2 reads/writes it).
- `prompt(session, text, timeout, on_progress)`: `session/prompt {sessionId, prompt: [{type: "text", text}]}`. `session/update` for that session only: `agent_message_chunk` text joined = `TurnOutcome.text`; `tool_call`/`tool_call_update` = `Progress::Tool {id, title, status}`; `usage_update` = `Progress::Context {used, size}` and `cost` (USD) = `usage.reported_cost`. Answer `stopReason` required; `usage` (`inputTokens`, `outputTokens`, `cachedReadTokens`, `cachedWriteTokens`, `thoughtTokens`) maps into `TurnUsage` (`calls` = 1). Thought chunks ignored.
- Timeout: send notification `session/cancel {sessionId}`, wait `cancel_grace` (`CANCEL_GRACE` 5 s) for the answer, return `AcpError::Timeout`; the caller kills the process tree.
- Agent requests while waiting: `session/request_permission` answers the first `allow_always`, else `allow_once`, else `reject_once`, else `cancelled` (`permission_answer`). Any other request: error `-32601` (`METHOD_NOT_FOUND`); `fs/*` and `terminal/*` are not offered in capabilities.
- `AcpError`: `Rpc {code, message, data}`, `AuthRequired {message}` (code `-32000`, `is_signed_out()`), `Timeout`, `Closed` (stdout ended), `Io` (write failed), `Protocol` (missing `sessionId`/`stopReason`). `authRequired` on reopen is returned, not retried as new.
- `auth_required_maybe_network(stderr)`: CLI 1.5.19 answers `authRequired` when it cannot reach Google and logs `token may still be valid`; true then (or on a network error text), so W2 re-checks before telling the owner to sign in.
- `classify_answer(text)` (on every turn, `TurnOutcome.failure`): the CLI reports failures as answer text. `Usage Limit Reached\n\n<detail>` (optional `⚠ ` prefix) = `QuotaLocked` when the detail says `individual|third-party quota reached ... resets in <n>`, else `QuotaReached`; `Verification Required` / `Please verify your account in your browser to continue` at the start = `Verification`; `The MCP server '<name>' failed to initialize ... Fix the MCP server` / `MCP load failed for <name>:` = `McpLoadFailed(name)`; `Agent execution error: ` / `Agent connection was lost ...` / `\n⚠ ` prefix = `classify_failure` of the text. Plain answers mentioning limits stay answers.
- `classify_failure(text)`: `Verification` (incl. `VALIDATION_REQUIRED`), then in order `LocationUnsupported`, `LicenseRefused`, `ModelAtCapacity` (`MODEL_CAPACITY_EXHAUSTED`), `QuotaLocked`, `QuotaReached`, `RateLimited` (`RESOURCE_EXHAUSTED`, 429, rate limit, too many requests), `ModelUnavailable` (not found / 410), `ServiceFailure` (`UNAVAILABLE`, 50x, overloaded), `SignInRefused`, `ToolFormatRefused`, `Network`. Patterns are behavioural facts from openbot's Antigravity flavor; Google does not document them.
- Terms guard: the module never opens the CLI's sign-in files and calls no Google endpoint (acceptance grep: `oauth-token|cloudcode|v1internal` has no match in `acp.rs`).
- Tests: `crates/bot/tests/agy_acp.rs` (13; scripted agent over `std::io::pipe`); fixture `tests/fixtures/agy_acp/init_auth_required.jsonl` (real 1.5.24 `initialize` + `session/new` answer, `{dir: in|out, msg}` per line). Spike: [spikes](spikes.md#agy-acp-2026-12-04).
- Gotcha: once the agent side has gone, the next request fails on the write first on Windows (`AcpError::Io("The pipe is being closed. (os error 232)")`), not with `Closed`; callers treat `Closed` and `Io` alike as "agent gone".

## Wiring (`backends/agy_turn.rs`, see [runner](runner.md#backends))
- Builds `Turn`, calls `run_turn` with `StallHooks` + `watch::WatchHooks` joined by `backends::Both`; `RunError` Display is the reply.
- Ping: throwaway temp dir, no conversation id read or saved on the thread.
- New conversation: `sync_global_rules("agy", None)`; session memory (M4) skipped.
- Not wired: `on_badge` -> job profile store and `Reply.usage` (no store yet); dashboard agy profile (flags from `Profile::from_json("{}")` + thread pick); lounge entries (`full_prompt(&[], ..)`).
- The global `EXTRA_PATH` setting is not wired; `tool_dirs_from_env()` is the agy-relevant part.
- Thread pin (2026-10-27): the first turn writes `agy_model.txt` / `agy_effort.txt`; later turns of that thread keep them over the dashboard ([claude](claude.md) `model_resolve`). A thread pinned before the agy rename keeps reading its `gemini_model.txt` / `gemini_effort.txt` (read only, never rewritten).
- Dashboard model / effort selects wired (2026-10-24): `Models::new_thread_pick` (store > env default) for the embed line and `default=`, `__default__` clears ([dashboard](dashboard.md)).
- Dashboard selects through model_pick; lounge entries from M8; session memory M4.
- Not here: agy progress-activity parsing for live progress (M3.7).

## Log lines
Prefix `agy: ` (`saengharness diag log --grep "agy: "`). Fields per [logging](logging.md#agent-log-convention-owner-2026-10-22).
- INFO `agy: run start` (`run_turn`; the caller logs `agy: turn start` with `channel`, see [claude](claude.md#log-lines)): `job`, `path` (session dir), `model`, `effort` (from flags; "" = none), `conversation` `resumed`|`new`, `session` (conversation id, "" when new), `len` (stdin line). Join to the turn by `job`.
- INFO `agy: attempt start`: `job`, `attempt` (0-based), `argv` (flags + `--conversation <id>`; prompt is on stdin, never logged).
- WARN `agy: attempt failed`: `job`, `attempt`, `ms`, `outcome=error`, `error` (`RunError`: not found, spawn, stdin write); turn returns the error.
- INFO `agy: attempt done`: `job`, `attempt`, `ms`, `code` (None = killed), `end` (`Exited`|`FinishGrace`|`Killed(..)`), `verdict` (None|`deliver`|`retry`), `len` (parsed text).
- INFO `agy: conversation saved` / ERROR `agy: conversation save failed`: `job`, `session`, `path`, `error`. Save failure = next turn opens a new conversation (lost context).
- WARN `agy: conversation dropped`: final text is a Gemini error about the conversation; `preview` of it. WARN `agy: conversation drop failed`: `path`, `error` (stale id stays: next resume fails again).
- WARN `agy: conversation read failed`: id file exists but unreadable (not NotFound); turn starts new.
- WARN `agy: stall watch tripped` (`StallHooks::on_poll`): `verdict` `deliver`|`retry`, `ms` since spawn, `preview` (reply or error detail). The run is killed next.
- WARN `agy: reply taken from transcript` (verdict deliver), `agy: retry one effort lower` (`attempt`, new `effort`), `agy: turn gave up after stall` (`preview` of the `⚠️ Gemini error` text).
- INFO `agy: run done`: `job`, `ms` (whole turn), `outcome` `ok`|`delivered`|`error`, `len`, `attempts`.
- INFO `agy: command resolved` (`resolve_agy_command`): `reason` `config`|`candidate`, `path`. WARN `agy: command falls back to path`: no candidate file, spawn searches PATH.
- INFO `agy: profile read`: `outcome` `stored` (`model`) | `default` (`reason=no row`). WARN `agy: profile read failed`: SQLite error, default used. WARN `agy: profile body invalid`: stored body not a JSON object, default used.
- INFO `agy: profile set` (`DbStore::set`, `model`, `effort` requested); WARN `agy: profile set rejected` (`error` unknown model / bad effort); INFO `agy: profile written` (`model`, `effort`); WARN `agy: profile write failed`.
- WARN `agy: profile effort fallback` (`DbStore::effort`): stored effort off the ladder; `model`, `stored`, `effort` used.
- INFO `agy: rules sync skipped` (`reason` `gate off`|`empty payload`), INFO `agy: rules sync done` (`outcome` `unchanged`|`written`, `path`, `len`), WARN `agy: rules file backed up` (`path`, `backup`), WARN `agy: rules sync failed` (`error`).
- ACP (`agy/acp.rs`): INFO `agy: acp initialized` (`load`, `resume`, `version`); INFO `agy: acp request done` (`method`, `id`, `ms`, `outcome=ok`); WARN `agy: acp request failed` (`method`, `id`, `ms`, `code`+`error` | `error` | `outcome=timeout`); INFO `agy: acp session reopened` (`session`, `method`); WARN `agy: acp reopen failed` (`session`, `method`, `error`, `next=session/new`); INFO `agy: acp session opened` (`session`, `models`); INFO `agy: acp permission answered` (`id`, `option`, `tool`); WARN `agy: acp agent request refused` (`id`, `method`, `code=-32601`); WARN `agy: acp turn timed out, cancel sent` (`session`, `id`, `ms`); INFO `agy: acp cancel done` (`answered`); INFO `agy: acp turn done` (`session`, `ms`, `stop`, `len`, `failure`); ERROR `agy: acp write failed` / `agy: acp reader spawn failed`; WARN `agy: acp read failed`. Prompt text, links and tokens are never logged.
- Silent by design: `stream.rs` parsers, `watch.rs` (`observe` runs per poll; its trip is logged by `on_poll`), `after_run`, `build_args`, `tool_dirs`.
