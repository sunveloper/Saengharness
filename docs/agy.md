# agy backend

Retired 2026-12-02, back 2026-12-05 as an ACP backend: a turn spawns the unmodified CLI as
`agy acp` and talks ACP over stdio ([Wiring](#wiring-backendsagy_turnrs)). Still retired: the
`/agy/v1` proxy (`agy_api`), the Anvil `[provider_agy]` / `[profile_agy*]` provider and the
`gemini_subagent` tool ([agy-api](agy-api.md)). The old print-mode path (`agy/run.rs`,
`stream.rs`, `watch.rs`) stays compiled but no turn calls it.

- Where: `crates/bot/src/agy.rs` + `crates/bot/src/agy/{acp,login,profile,run,stream,watch}.rs` (ACP client + spawn, `!agy login`, profile, retained print-mode loop, tool dirs, lounge context, global-rules sync for the agy target).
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
- `MODELS` (offline fallback when no CLI list was discovered; agy 1.5.24 ACP offer, CLI order, fixture `tests/fixtures/agy_acp/signed_in_new_prompt.jsonl`): `gemini-4-neon` Gemini 4 Neon (low/medium/high/xhigh), `gemini-4-carbon` Gemini 4 Carbon (low/medium/high), `gemini-4-hydrogen` Gemini 4 Hydrogen (low/medium/high/xhigh). `gemini-pro-orchestrator*` and `claude-*` are left out: reachable via the discovered list only. Dropped 2026-12-05: `gemini-3.8-flash`, `Gemini 4 Argon` (not offered any more); a stored profile naming one loads as no override (WARN `agy: profile model dropped`, `model`, `reason=model not offered`); a thread pin on one is passed through as `--model`/ACP pick with no effort. `DEFAULT_EFFORT` = `medium`; `DEFAULT_OPTION` = `__default__` (select value for "no model").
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
Design: [agy-acp-backend](designs/agy-acp-backend.md). Wired by `backends/agy_turn.rs` (below).
- `apply_pick(session, model, effort)`: model = `session/set_config_option {sessionId, configId, value}` when the session has a model select, else `session/set_model {sessionId, modelId}`; skipped when it is `current_model` or not in a non-empty `models` list (WARN `agy: acp model not offered`). Effort only through the `configOptions` entry with `category: "thought_level"` (`AcpSession.efforts` / `effort_config_id`) when it lists the value; else nothing is sent.
- Spawn: `real_spawn()` = `spawn_program(Program::Agy)` (the claude SDK transport calls `spawn_program(Program::Claude)`; log prefix `agy: acp` vs `claude: sdk` follows the program) + `ARGS` (`["acp"]`), piped stdio, `env_clear` + `Launch.env`, `ConsoleMode::Inherit`, a kill-on-close `JobObject`; pid on `JobProcs.children` (+ `set_job` so `!kill` reaches it). stderr drained into `Conn.stderr`. `Conn.wait(limit)` polls the exit, `Conn.kill()` = job kill + tree kill + reap (idempotent). The caller unregisters the pid. Tests inject a `Spawn` (`Backends::with_acp_spawn`).
- `Watchdog::arm(pid, limit)`: tree-kills the agent when the guard is not dropped by then (`HANDSHAKE_LIMIT` 120 s over `initialize` + open + pick; requests before the prompt have no own limit).
- `read_session(dir)` / `save_session(dir, id)`: `SESSION_FILE`, BOM-tolerant, blank = none.
- `AcpClient<W: Write>::new(reader: impl BufRead + Send + 'static, writer)`: JSON-RPC 2.0, one JSON object per line. The reader runs on its own thread (`agy-acp-reader`) feeding an mpsc channel, so `prompt` can time out. Non-JSON lines are skipped (debug log).
- `initialize()`: `{protocolVersion: 1, clientInfo: {name: "saengharness", version}, clientCapabilities: {fs: {readTextFile: false, writeTextFile: false}, terminal: false}}`. Fills `InitInfo {load_session (agentCapabilities.loadSession), resume (sessionCapabilities.resume present), auth_methods, agent_version}`. CLI 1.5 offers its full model list to any client that sends `clientInfo` (1.4 only to `zed`, per openbot).
- `open_session(cwd, saved)`: saved id + `resume` advertised = `session/resume`, else `loadSession` = `session/load`; params `{sessionId, cwd, mcpServers: []}`. Any error other than `authRequired` = WARN, then `session/new {cwd, mcpServers: []}`. `AcpSession {id, reopened, models, current_model, model_config_id}`: models from the `configOptions` entry with `category: "model"` (`value`/`name`, `currentValue`, `id` = config id for `session/set_config_option`), else `models.availableModels[]` (`modelId`/`name`, `currentModelId`; set via `session/set_model`). CLI order kept (best first). `SESSION_FILE` = `agy_acp_session.txt` (W2 reads/writes it).
- `prompt(session, text, timeout, on_progress)`: `session/prompt {sessionId, prompt: [{type: "text", text}]}`. `session/update` for that session only: `agent_message_chunk` text joined = `TurnOutcome.text` (each chunk also `Progress::Message`); `agent_thought_chunk` text = `Progress::Thought`; `tool_call`/`tool_call_update` = `Progress::Tool {id, title, status}`; `usage_update` = `Progress::Context {used, size}` and `cost` (USD) = `usage.reported_cost`. Answer `stopReason` required; `usage` (`inputTokens`, `outputTokens`, `cachedReadTokens`, `cachedWriteTokens`, `thoughtTokens`) maps into `TurnUsage` (`calls` = 1).
- Timeout: send notification `session/cancel {sessionId}`, wait `cancel_grace` (`CANCEL_GRACE` 5 s) for the answer, return `AcpError::Timeout`; the caller kills the process tree.
- Agent requests while waiting: `session/request_permission` answers the first `allow_always`, else `allow_once`, else `reject_once`, else `cancelled` (`permission_answer`). Any other request: error `-32601` (`METHOD_NOT_FOUND`); `fs/*` and `terminal/*` are not offered in capabilities.
- `AcpError`: `Rpc {code, message, data}`, `AuthRequired {message}` (code `-32000`, `is_signed_out()`), `Timeout`, `Closed` (stdout ended), `Io` (write failed), `Protocol` (missing `sessionId`/`stopReason`). `authRequired` on reopen is returned, not retried as new.
- `auth_required_maybe_network(stderr)`: CLI 1.5.19 answers `authRequired` when it cannot reach Google and logs `token may still be valid`; true then (or on a network error text), so W2 re-checks before telling the owner to sign in.
- `classify_answer(text)` (on every turn, `TurnOutcome.failure`): the CLI reports failures as answer text. `Usage Limit Reached\n\n<detail>` (optional `⚠ ` prefix) = `QuotaLocked` when the detail says `individual|third-party quota reached ... resets in <n>`, else `QuotaReached`; `Verification Required` / `Please verify your account in your browser to continue` at the start = `Verification`; `The MCP server '<name>' failed to initialize ... Fix the MCP server` / `MCP load failed for <name>:` = `McpLoadFailed(name)`; `Agent execution error: ` / `Agent connection was lost ...` / `\n⚠ ` prefix = `classify_failure` of the text. Plain answers mentioning limits stay answers.
- `classify_failure(text)`: `Verification` (incl. `VALIDATION_REQUIRED`), then in order `LocationUnsupported`, `LicenseRefused`, `ModelAtCapacity` (`MODEL_CAPACITY_EXHAUSTED`), `QuotaLocked`, `QuotaReached`, `RateLimited` (`RESOURCE_EXHAUSTED`, 429, rate limit, too many requests), `ModelUnavailable` (not found / 410), `ServiceFailure` (`UNAVAILABLE`, 50x, overloaded), `SignInRefused`, `ToolFormatRefused`, `Network`. Patterns are behavioural facts from openbot's Antigravity flavor; Google does not document them.
- Terms guard: the module never opens the CLI's sign-in files and calls no Google endpoint (acceptance grep: `oauth-token|cloudcode|v1internal` has no match in `acp.rs`).
- Tests: `crates/bot/tests/agy_acp.rs` (13; scripted agent over `std::io::pipe`); fixture `tests/fixtures/agy_acp/init_auth_required.jsonl` (real 1.5.24 `initialize` + `session/new` answer, `{dir: in|out, msg}` per line). Spike: [spikes](spikes.md#agy-acp-2026-12-04).
- Grok flavor (`pub enum Flavor { Agy, Grok }`, `AcpClient::with_flavor(reader, writer, Flavor::Grok)`; `new` = `Agy`, unchanged behaviour). Design [grok-cli-backend](designs/grok-cli-backend.md). Differences, all behind `flavor == Grok`: (1) version from `agentInfo.version` else `_meta.agentVersion` (shared fallback; grok 1.0.97 sends no `agentInfo`); (2) after `initialize`, `authenticate {methodId}` from `grok_auth_method(auth_methods, env)`: `xai.api_key` when env `XAI_API_KEY` is non-blank and advertised, else `cached_token` when advertised, else skipped (INFO `grok: acp authenticate skipped`, `offered`); `AcpClient.env` is the injectable lookup (process env by default); `authRequired` from `authenticate` = `AcpError::AuthRequired`; (3) no `_meta` on session params (`disabled_tools` ignored); (4) usage from `result._meta.usage`, fallback `result.usage`: `inputTokens - cachedReadTokens` = `tokens.input` (grok's `inputTokens` includes cached reads), `outputTokens`, `cachedReadTokens` = `cache_read`, `cacheCreationTokens` = `cache_write_5m`, `reasoningTokens` = `reasoning`, `modelCalls` = `calls` (min 1), `costUsdTicks / 1e10` = `reported_cost` USD (unit confirmed, [spikes](spikes.md#grok-acp-2026-12-05)); (5) `Failure::EmptyAnswer` for a JSON-RPC error matching `\bempty response from model\b` (returned as `Ok(TurnOutcome)`, `stop_reason = "error"`) or `end_turn` with blank text and no `tool_call*`/`plan`/`*compact*` update; (6) `_x.ai/session_notification` with `update.sessionUpdate = "retry_state"` = INFO `grok: acp retrying` (`state`, `attempt`, `max`, `error_type`), other kinds DEBUG `grok: acp notification ignored`. Shared for both: a reopen error `-32603` with `data.code = "FS_NOT_FOUND"` (grok: session gone) falls to `session/new` (WARN `... reopen failed`, `gone=true`, `next=session/new`); agent requests other than `session/request_permission` (`x.ai/ask_user_question`, `x.ai/exit_plan_mode`, ...) get `-32601`. Every `AcpClient` log line takes its prefix from the flavor (`agy: acp <event>` / `grok: acp <event>`, macro `acp_log!`); `spawn_program` keeps its `agy: acp` / `claude: sdk` prefix until `Program::Grok` exists (GK2). Tests: `crates/bot/tests/grok_acp.rs` (16, incl. 4 `grok_feature_env`).
- Gotcha: once the agent side has gone, the next request fails on the write first on Windows (`AcpError::Io("The pipe is being closed. (os error 232)")`), not with `Closed`; callers treat `Closed` and `Io` alike as "agent gone".

## Wiring (`backends/agy_turn.rs`, see [runner](runner.md#backends))
- `agy` is in `backend_taxonomy::BACKENDS` / `dispatch::BACKENDS` again (order Anvil, Claude, Gemini); `!agy` / `!gemini` switch to it.
- One `agy acp` process per turn: session dir (`SessionStore::prepare`), `acp::read_session` (none = new session: `sync_global_rules("agy", None)` + memory prefix), `Models::resolve(AGY, ..)`, spawn, `initialize`, `open_session(cwd, saved)` (a failed reopen falls back to `session/new`), a new id is saved to `agy_acp_session.txt`, the CLI's model list goes to `ModelStore::discovered`, `apply_pick`, `prompt` with `AGY_TIMEOUT_MS`. Then stdin is closed, 3 s exit grace, tree kill, pid unregistered.
- Ping (`is_ping`): throwaway dir under the temp dir, no lounge, no session read or saved, dir removed after.
- Prompt = `full_prompt(lounge_context, prompt)` (lounge block first); env = `cli_env(vars, extra_env(lounge_url), tool_dirs_from_env(), show)`.
- Reply: `TurnOutcome.text`; a CLI failure notice (`failure` set) is prefixed `⚠️ ` unless already an error result; empty text = `⚠️ Gemini (agy) returned no reply (stop: ..)`. Usage: `TurnOutcome.usage` -> `stash_usage` (ledger row, token record). Follow-up chips stripped as on every backend.
- Errors: spawn `NotFound` = `RunError::NotFound` text with `install_hint`; `authRequired` = sign-in text naming `!agy login` (or, when `auth_required_maybe_network(stderr)`, a network note: no sign-in asked); `Timeout` = cancel sent + process ended; `Closed`/`Io` = ended before answering + stderr tail (500 chars). A failed pick only logs (`agy: acp pick failed`) unless it is `authRequired`.
- Thread pin: `agy_model.txt` / `agy_effort.txt` via `Models` ([claude](claude.md) `model_resolve`); old `gemini_model.txt` / `gemini_effort.txt` read only.
- Card feed: `agy_turn::CardFeed` is the `on_progress` of `prompt`. It appends agy `step_update` NDJSON to `.job_<id>.stdout` in the session dir (`session::job_io_paths`), the file the card tails with `Parser::Agy` (`live_progress::parse_agy`): `Message` = `agent_response` (💬), `Thought` = `step_type: thought` (🧠, folded like harness reasoning), first sight of a tool call id = `tool` `ACTIVE` with `tool_name` = title (updates of the same id skipped). No job id = no file. Logs: `agy: card feed done` (events, thoughts, tools, failed counts, never thought text), `agy: card feed not opened` / `agy: card feed write failed` (card shows no progress; the turn goes on). Not here: the live usage meter (Harness-only, `jobs.rs`). The ACP turn runs no runner watch hooks, so `watch.rs` never reads this file.

## Tool trimming
Design CS.4 ([claude-sdk-protocol](designs/claude-sdk-protocol.md#design-tool-trimming-all-backends)): the CLI's own ACP field only.
- `AGY_DISABLED_TOOLS` (list, default `["schedule", "run_workflow"]` = OpenBot `acp-flavor-antigravity.ts` `sessionMeta`): `agy_turn.rs` sets `AcpClient::disabled_tools`; `open_session` adds `_meta: {antigravity: {disabledTools: [...]}}` to `session/new` and to the `session/resume`/`session/load` reopen (as OpenBot). Empty list = no `_meta`.
  - Live check 2026-12-05 (agy 1.5.24): the field is accepted but not honored (a disabled `read_file` still ran); the default is kept as harmless ([spikes](spikes.md#cli-tool-trimming-live-checks-2026-12-05)).
- Log: INFO `agy: acp tools disabled` (`tools`, comma-joined) per session open that carries it.

## Models (`agy/profile.rs` `DbStore`)
- `DbStore::models()` / `ModelStore::table()` = the list the CLI last offered (`discovered`, cached per process in the store, CLI order), else `profile::MODELS`. An empty offer keeps the cache. One resolver: the dashboard selects, `!model`, the badge (`jobs::model_label` -> `profile::spec`) and the summary read it.
- `discovered_specs(offered)`: a `MODELS` id keeps its own row (label, ladder, emoji); any other id is registered (append-only, leaked once) for `spec()` under the CLI's name, emoji `♊`, no effort ladder.
- The method the CLI uses for its model list is unconfirmed (W1 spike could not sign in): `acp.rs` reads both `configOptions` and `models`.

## Sign-in (`agy/login.rs`, `!agy login`)
- `!agy login` (dispatch chain entry ahead of the shorthands; `login::installed()`, set once at boot by `login::install(Backends::agy_login(..))`): spawns `agy acp --login` with `SSH_CONNECTION=127.0.0.1 0 127.0.0.1 0` (`LINK_ONLY_ENV`: the CLI prints the link instead of opening a browser on the bot host), waits up to 30 s for the first `https://` link on stdout/stderr and posts it with one 📋 button (`login::components`, custom_id `saengharness:agy_login:paste`). A second `!agy login` while one runs reposts the link.
- 📋 (`router/agy_login.rs`, kind `agy_login`): with a sign-in waiting (`Login::waiting`) it opens `login::code_modal` (one input, 1..2048 chars, submit id `saengharness:agy_login:code`); the submit posts `checking_text`, hands the value to `dispatch::commands::agy_login_submit` (the `!agy login <code>` path) and posts the verdict. No flow waiting (expired, used up, restart): the click or submit answers `login::expired_text`. One flow per bot, so the button carries no flow id: an old button feeds a newer flow.
- `!agy login <code>`: `clean_code` (trimmed, 1..2048 chars, no control chars) is written to the CLI's stdin + `\n`; exit 0 within 60 s = signed in, else the exit code and the output tail (links cut) are the reply. The flow expires after 10 min without a code (process killed). After a non-zero exit `drain_reader` waits up to 500 ms for the `agy-login-out` reader thread before the tail is read (INFO `op=login.reader_drain ms finished`).
- The CLI writes its own sign-in; the bot never opens or reads the CLI's token files and never calls `authenticate` from a status probe. The link and the code are never logged.
- Concept from nightly-labs/openbot (antigravity code sign-in, re-implemented).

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
- INFO `agy: acp tools disabled` (`AcpClient::with_meta`): `tools` sent as `_meta.antigravity.disabledTools` ([tool trimming](#tool-trimming)).
- INFO `agy: command resolved` (`resolve_agy_command`): `reason` `config`|`candidate`, `path`. WARN `agy: command falls back to path`: no candidate file, spawn searches PATH.
- INFO `agy: profile read`: `outcome` `stored` (`model`) | `default` (`reason=no row`). WARN `agy: profile read failed`: SQLite error, default used. WARN `agy: profile body invalid`: stored body not a JSON object, default used.
- INFO `agy: profile set` (`DbStore::set`, `model`, `effort` requested); WARN `agy: profile set rejected` (`error` unknown model / bad effort); INFO `agy: profile written` (`model`, `effort`); WARN `agy: profile write failed`.
- WARN `agy: profile effort fallback` (`DbStore::effort`): stored effort off the ladder; `model`, `stored`, `effort` used.
- INFO `agy: rules sync skipped` (`reason` `gate off`|`empty payload`), INFO `agy: rules sync done` (`outcome` `unchanged`|`written`, `path`, `len`), WARN `agy: rules file backed up` (`path`, `backup`), WARN `agy: rules sync failed` (`error`).
- ACP (`agy/acp.rs`): INFO `agy: acp initialized` (`load`, `resume`, `version`); INFO `agy: acp request done` (`method`, `id`, `ms`, `outcome=ok`); WARN `agy: acp request failed` (`method`, `id`, `ms`, `code`+`error` | `error` | `outcome=timeout`); INFO `agy: acp session reopened` (`session`, `method`); WARN `agy: acp reopen failed` (`session`, `method`, `error`, `next=session/new`); INFO `agy: acp session opened` (`session`, `models`); INFO `agy: acp permission answered` (`id`, `option`, `tool`); WARN `agy: acp agent request refused` (`id`, `method`, `code=-32601`); WARN `agy: acp turn timed out, cancel sent` (`session`, `id`, `ms`); INFO `agy: acp cancel done` (`answered`); INFO `agy: acp turn done` (`session`, `ms`, `stop`, `len`, `failure`); ERROR `agy: acp write failed` / `agy: acp reader spawn failed`; WARN `agy: acp read failed`. Prompt text, links and tokens are never logged.
- Turn (`backends/agy_turn.rs`): INFO `agy: turn start` (`channel`, `job`, `model`, `effort`, `source`, `ping`, `session`, `resume`, `reason`); INFO `agy: global rules sync` (`synced`); INFO `agy: acp spawned` (`pid`, `job`, `cwd`); ERROR `agy: acp spawn failed` (`cwd`, `error`, `kind`); INFO `agy: acp session saved` / ERROR `agy: acp session save failed` (`path`, `next`); INFO `agy: models discovered` (`models`, `first`); INFO `agy: acp model set` (`model`, `method`) / `agy: acp effort set`; WARN `agy: acp pick failed`; WARN `agy: acp watchdog killed the agent` (`pid`, `ms`); INFO `agy: acp process done` (`code`, `stderr_len`) / `agy: acp process ended` (`pid`); INFO `agy: turn done` (`ms`, `outcome` `ok`|`cli failure`, `stop`, `len`); WARN `agy: turn failed` (`error`); WARN `agy: turn needs sign-in` (`next=!agy login`) / `agy: turn needs network`; WARN `agy: acp session read failed`.
- Sign-in (`agy/login.rs`): INFO `cmd: agy login` (`has_code`); INFO `agy: login started` / `agy: login link reposted`; INFO `agy: login done` (`outcome=signed in`); WARN/ERROR `agy: login failed` (`op` `spawn`|`link`|`code write`|`exit`, `code`, `len`); INFO `agy: login ended` (`outcome=expired`); INFO/WARN `agy: login code refused` (`outcome` `no flow`|`expired`); ERROR `agy: login task failed` (`op` `start`|`submit`); INFO `router: agy login click` (`action` `paste`|`code`, `waiting`); WARN `router: agy login click refused` (`reason=no flow`).
- Silent by design: `stream.rs` parsers, `watch.rs` (`observe` runs per poll; its trip is logged by `on_poll`), `after_run`, `build_args`, `tool_dirs`.
