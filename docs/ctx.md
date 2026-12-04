# Context sandbox, hooks, sub-agent MCP

- Where: `crates/bot/src/ctx.rs` (settings, child env) + `ctx/{cli,exec,hook,store}.rs`, `crates/bot/src/hooks.rs` (`--settings` / `--mcp-config` files), `crates/bot/src/mcp_subagent.rs`, dispatch `src/main.rs` `tool()`. Covers the ctx sandbox, ctx CLI, ctx hook and gemini sub-agent MCP server.
- `ctx`, `hook`, `mcp` run before config resolution: no config file, no log, no instance lock. Exit via `std::process::exit(code)` (raw i32, Windows codes pass through).
- Design: [architecture](architecture.md) lines on `saengharness ctx|hook|mcp`.

## Settings and child env (`ctx.rs`)
- `SAENGHARNESS_CTX` (`[saengharness] ctx`) default on; `SAENGHARNESS_CTX_INTENT_BYTES` 5000 clamped 500..=100000; `AGY_SUBAGENT_TIMEOUT_S` 180 clamped 1..=86400 ([config](config.md#bot-settings-botlifecyclebootsettingsfrom_settings)).
- `CtxSettings::from_settings`; `ctx_env(cfg, db, session, exe)` = `[(SAENGHARNESS_CTX_DB, db), (SAENGHARNESS_CTX_SESSION, thread id), (SAENGHARNESS_CTX_EXE, exe slashed), (SAENGHARNESS_CTX_INTENT_BYTES, n)]`; `[]` when off.
- CLI fallbacks when env unset: db `<temp>/saengharness_ctx.db`, session `default`, exe = `current_exe`, intent bytes 5000 (floor 500, no ceiling); blank = unset. `CliEnv::from_process` = `CliEnv::from_lookup(&|k| env::var(k).ok())` (tests pass a map).
- Paths in commands are slashed (`\` to `/`): one backslash in a bash line breaks it.

## `saengharness ctx` (`ctx/cli.rs`)
- Output <= intent bytes: printed raw. Bigger: indexed into `ctx.db` (`ctx/store.rs`, own migrations, 14-day retention, `cleanup` each index) under the session; prints intent hits (4 best chunks of this source) or head 1000 B + note + tail 1000 B (char-boundary cut).
- Note: `[ctx] {bytes} bytes ({lines} lines) indexed as source #{sid}. More: "{exe}" ctx search "query" --source {sid}` then `[ctx] terms: a, b, ...` (10 terms). No hit: `[ctx] no section matched intent '{repr}'; head and tail follow`.
- Hit format: `--- #{source} {label} :: {title}\n{snippet}`, joined by a blank line.
- Index failure (DB locked, unwritable): `[ctx] {bytes} bytes not indexed: {err}` + head/tail.
- Every output ends with one `\n` (`finish`).

| Command | Behaviour | Exit |
|---|---|---|
| `ctx run [--intent S] [--timeout F=120] [--b64 URLSAFE] [--] CMD...` | Git Bash `-c CMD`, stderr merged; no bash = `cmd /D /S /C` (Windows) / `sh -c`. One part verbatim, several shlex-joined. `BASH_ENV`, `ENV` removed. Label `run: {first 120 chars}` | child code; 124 timeout (tree killed, line `[ctx] command timed out after {N}s; process tree killed`); 127 spawn failed; 2 bad `--b64` or empty command |
| `ctx file PATH --intent S` | Reads lossy UTF-8; label `file: {absolute path}` | 0; 1 unreadable (`[ctx] file: {path}: {err}`) |
| `ctx search Q... [--source N]` | Per query `## {q}` + 2 best hits or `(no match)`; cap 40000 chars then `[ctx] output cap 40000 chars reached; remaining queries skipped` | 0; 2 throttled (> 8 calls / 60 s per session: `[ctx] search throttled: over 8 calls in 60s. ...`); 1 store error |

- `exec::capture(cmd, stdin, merge, timeout)`: drains stdout/stderr on threads (merge = one `std::io::pipe` for both), deadline via `checked_add` (huge timeout = none), timeout = `kill_process_tree` + `kill`.

## Hooks (`hooks.rs`, `ctx/hook.rs`)
- `claude_settings_args(session_dir, exe, &Hooks{ctx, compact_context, rule_context, read_gate_context})` writes `<session>/ctx_settings.json` = `{"hooks":{"PreToolUse":[...],"SessionStart":[...]}}`, returns `["--settings", path]`; no hook or write error = `[]` (warn).
- PreToolUse order: Bash `"<exe>" hook ctx`; Bash `"<exe>" hook rule "<ctx>"`; Read `"<exe>" hook read-gate "<ctx>"`. SessionStart matcher `compact`: `"<exe>" hook compact "<session>/compact_context.txt"` (text written to file, never inlined: no shell quoting).
- `hook ctx`: stdin = claude PreToolUse JSON; noisy Bash (tests, builds, installs, recursive listings; `is_noisy`) rewritten to `"<exe>" ctx run --timeout N --b64 <cmd>` (N = tool timeout - 5 s, default 120 s). Fail-open: anything unexpected prints nothing, exit 0. Claude only.
- `hook compact FILE`: prints file bytes exactly; missing file prints nothing. Exit 0.
- `hook rule`, `hook read-gate`: M5 stubs, drain stdin, print nothing, exit 0.

## MCP sub-agent (`mcp_subagent.rs`)
- `mcp_config_args(session_dir, exe, &Subagent{agy_command, model, timeout_s, lounge_url})` writes
  `<session>/mcp_subagent.json` with only the live servers: `{"mcpServers":{"repo-memory":…,
  "craft":…}}` plus `["--mcp-config", path, "--allowedTools", "<their tools>"]`; caller adds
  `--strict-mcp-config`. No memory server and no craft gateway = `[]` (no file written). The
  `gemini-subagent` entry is gone (retired 2026-12-02, [harness](harness.md#sub-agent-tool)); the
  `Subagent` value and `hooks::subagent_env` are kept for that refusal-only seam.
- `saengharness mcp subagent`: retained JSON-RPC 2.0 server, but every `tools/call` answers
  `Gemini error: Gemini (agy) is disabled` — no `Program::Agy` spawn (2026-12-02).
- Methods: `initialize` (protocol `2024-11-05`, server `saengharness-gemini-subagent`); no `id` or `notifications/initialized` = no reply; `ping` = `{}`; `tools/list` = tool `gemini_subagent` (`prompt` required); `tools/call` = `{"content":[{"type":"text","text":...}],"isError":bool}`, empty prompt = `prompt is required`, any other prompt = `Gemini error: Gemini (agy) is disabled` with `isError` true (2026-12-02: no spawn); unknown tool = -32602 `Unknown tool 'x'`; else -32601 `Method not found: m`.
- The retained agy call (`AgyCall::call_agy`, unreachable from production): `Program::Agy`, no window, cwd session dir, args `--input-format stream-json --output-format stream-json --print-timeout {N}s --dangerously-skip-permissions [--model M] [--conversation ID]`, stdin `{"event":"user","message":{"content":prompt}}`, killed at N + 15 s (`Gemini error: sub-agent call timed out`). Missing binary: `Gemini error: agy binary not found at '...'`.
- Reply parse (`parse_agy_stream_result`): last `result` event `response`, else `Gemini error: {error}`, else `(Gemini did not return a reply)`; no result event: `Gemini error:\n{stderr}`, else raw stdout. Conversation id (init or result event) saved to `<session>/agy_subagent_conversation_id.txt` (not the agy backend's file: they would stomp each other).

## Log lines
Prefixes `ctx: `, `hook: `, `mcp: `. Fields per [logging](logging.md#agent-log-convention-owner-2026-10-22). `saengharness ctx|hook|mcp` run with no log subscriber (see top), so their lines are no-ops today; only `ctx_env`, `hooks.rs` and anything a bot-process caller reaches land in the log. Never add a stdout writer there: hook/mcp answer on stdout.
- INFO `ctx: env built` (`session`, `path` = ctx.db) / `ctx: env skipped` (`reason=sandbox off`): `ctx_env` per backend run.
- WARN `ctx: env fallback`: `SAENGHARNESS_CTX_DB` or `SAENGHARNESS_CTX_SESSION` unset; temp db / `default` session used.
- INFO `ctx: run start` (`session`, `len`, `preview` of the command, `timeout_s`), INFO `ctx: run done` (`code`, `len` output, `ms`). WARN `ctx: run bad b64`, `ctx: run skipped` (no command), `ctx: run falls back to platform shell` (no Git Bash), `ctx: run spawn failed`, `ctx: run timed out` (exit 124).
- INFO `ctx: file start` (`path`); WARN `ctx: file unreadable` (`error`, exit 1).
- INFO `ctx: output sandboxed`: `outcome` `raw` (≤ intent bytes) | `matched` (intent hits) | `head-tail`; `len`. WARN `ctx: index failed`: head + tail printed without a source id.
- INFO `ctx: search start` (`count` queries, `source`), INFO `ctx: search done` (`count` blocks, `len`), WARN `ctx: search queries skipped` (40 000-char cap), WARN `ctx: search failed` (exit 1).
- Store: INFO `ctx: source indexed` (`source`, `count` chunks, `len`, `replaced`, `preview` = label), WARN `ctx: index write failed`, INFO `ctx: store search done` (`count` hits, `source`, `preview` = query), WARN `ctx: fts query failed` (read as no match), INFO `ctx: old sources dropped` (`count`, only when > 0), WARN `ctx: search throttled` (`count` calls in window).
- `exec::capture` (shared with mcp): WARN `ctx: child timed out` (`ms`), `ctx: pipe read failed`, `ctx: stdin write failed`, `ctx: output lost` / `ctx: stdin feed lost` (reader/feeder thread panicked).
- `hook ctx` (`respond`): INFO `hook: ctx payload handled` (`tool`, `outcome` `rewritten`|`ignored`); WARN `hook: ctx payload unparsable` (`len`, `error`).
- `hooks.rs`: INFO `hook: settings written` (`path`, bools `ctx`/`rule`/`read_gate`/`compact`), INFO `hook: settings skipped` (no hook), WARN `hook: settings write failed`; INFO `mcp: config written` (`path`, `model`, `timeout_s`, bools `memory`/`rea`), WARN `mcp: config write failed`. A failed write = the run goes without that flag.
- MCP server: INFO `mcp: request` (`method`), INFO `mcp: no reply` (notification), WARN `mcp: unknown tool`, `mcp: method not found`, `mcp: subagent call rejected` (empty prompt), `mcp: line skipped` (non-object stdin line).
- `AgyCall::call`: INFO `mcp: subagent call start` (`model`, `conversation` `resumed`|`new`, `path`, `len`, `preview`, `argv`), INFO `mcp: subagent call done` (`ms`, `code`, `outcome` `ok`|`error`, `len`), WARN `mcp: subagent call timed out` (`ms`, `timeout_s`), `mcp: agy not found`, `mcp: subagent spawn failed`, `mcp: session dir not created`, `mcp: conversation read failed`; INFO `mcp: conversation saved` / WARN `mcp: conversation save failed` (`session`, `path`).

## Not supported
- Bash lookup via `CLAUDE_CODE_GIT_BASH_PATH` / PATH `bash`: `Program::GitBash` only; non-Windows uses `sh`, not `/bin/bash`.
- Per-thread DB file: one shared `ctx.db` with a session column.
- Ollama sub-agent / `SUBAGENT_BACKEND`: gemini only. Memory MCP server, `enabledPlugins`: M4. Rule / read-gate hook logic: M5. MCP `-32000` internal-error catch: no panic path.

## Tests (`#[test]` count)
- `crates/bot/tests/ctx_store.rs` (12), `ctx_hook.rs` (5), `ctx_sandbox.rs` (14: settings, env, settings/MCP files, unwritable dir), `mcp_subagent.rs` (11: dispatch, parse, argv, missing agy, serve loop).
- `tests/ctx_cli.rs` (16): built `saengharness`, exit codes 0/1/2/124, raw vs indexed output, throttle, compact hook command run through a shell.

## Gotchas
- `ctx` subcommands must never touch config: a backend runs them mid-turn from any cwd.
- `trailing_var_arg`: `ctx run -- npm test` and `ctx run "npm test"` both work; flags after the first command word belong to the command.
- clap usage errors exit 2, same code as throttle/bad `--b64`.
