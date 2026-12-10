# Memory API, memory MCP server, read gate

Memory worker HTTP surface (read side only), the memory MCP gateway and
the read-gate hook. Code: `crates/bot/src/{memory_api,mcp_memory,read_gate}.rs`; search engine
`crates/memory/src/{mem_search,lookup}.rs`.

## Memory API (`memory_api.rs`)
- One axum server on `0.0.0.0:<port>` (`lan::layer`; memory routes loopback peers only, [web-routes](web-routes.md#lan)): memory routes + [kanban](kanban.md) + [lounge](lounge.md) routes.
- Port: setting `SAENGHARNESS_LOUNGE_PORT` (`[saengharness] lounge_port`). Empty or `0` = bind
  `0.0.0.0:0` (OS picks a free port). Set = that port, no fallback (probe-binds `127.0.0.1:<port>` first: Windows lets `0.0.0.0:N` bind beside another process's `127.0.0.1:N`): bind fails (busy) ->
  ERROR `memory-api: bind failed` (outcome `boot stops`), `start_with` returns `Err`,
  `wiring::build` maps it to `BootError::Port` (`web API port: 0.0.0.0:<port>
  (SAENGHARNESS_LOUNGE_PORT): <os error>`), main logs it and exits (`bind_listener`).
  The bound port (`local_addr`) is the only port anything reads: `endpoint().url`, `ApiState`
  Host/Origin checks, MCP env `SAENGHARNESS_MEMORY_URL`, read-gate `worker_url`, log
  `memory-api: listening` (field `port`). Never read the setting elsewhere.
- Started by `lifecycle::wiring::build` via `memory_api::start_with(settings, db, |port| kanban_api::routes(..).merge(lounge::routes(..)))` -> `io::Result<Option<BootLoop>>` (`start` = no extra routes); extra routes merge into the same router with their own guard ([kanban](kanban.md)).
  Opens `saengharness.db` with `memory::MIGRATIONS`, runs `ensure_segmenter_version` once, binds,
  publishes `memory_api::endpoint()` (process-global `OnceLock<Endpoint{url, token}>`).
  DB open failure (WARN): `Ok(None)`, memory tools and read gate go inert. Bind failure: `Err`
  (boot stops, above).
- Token: `new_token()` = 32 random bytes hex, fresh per launch. Never in config, never in
  `read_gate.json` or `mcp_subagent.json`; children get it through env `SAENGHARNESS_MEMORY_TOKEN`: MCP
  server via the MCP config env block holding the placeholder `${SAENGHARNESS_MEMORY_TOKEN}` (claude
  CLI env expansion; `hooks::mcp_config_args_with`), read-gate hook via the claude CLI process env (`read_gate::hook_env`, added in
  `ClaudeEnv::run`; hooks inherit the CLI env).
- Guard order (every route): `Host` must be `127.0.0.1:<port>` or `localhost:<port>` and `Origin`
  (if sent) `http://127.0.0.1:<port>` / `http://localhost:<port>`, else 403 (DNS rebinding);
  `Authorization: Bearer <token>` compared in constant time (`subtle`), else 401; POST without
  `content-type: application/json` -> 415.
- Request caps (consts in `memory_api.rs`): body > `MAX_BODY_BYTES` 64 KiB -> 413
  (`DefaultBodyLimit`); by-file > `MAX_PATHS` 64 `path` params, a `path` > `MAX_PATH_BYTES`
  4096 bytes, > `MAX_PROJECTS` 64 projects, or a project > `MAX_PROJECT_BYTES` 512 bytes -> 400
  with the reason as text + WARN `memory-api: request too large`. The read gate sends ≤4 paths,
  1 project.

| Route | In | Out |
|---|---|---|
| `POST /api/memory/mem-search` | mem_search tool arguments (JSON) | 200 `{"content":[{"type":"text","text"}],"isError":bool}`; contract/backend errors are `isError:true`, still 200 |
| `GET /api/memory/observations/by-file` | `path` (repeatable, any spelling; a folder also matches its direct child files, not deeper), `projects` (repeatable or comma list; none = all), `limit` (default 20, 1..=100) | `{"observations":[observation_json...],"count"}` ranked: modified path (or direct child of a folder path) +2, <= 3 files +2 (<= 8: +1), one per session, ties newest first; pool = newest max(40, limit) |

- mem-search continuation scope is `api/global` (one bearer per launch); HMAC key random per
  launch (`MemSearch::random`), so continuations die on restart.
- Not implemented (no caller; the bot writes memory in-process): the worker's session/observation write
  routes, `/api/search`, timeline, context-inject routes.
- `memory_api::http(url, authorization, body, timeout)`: blocking client for child processes
  (own current-thread runtime, `no_proxy`). Never call it on a tokio worker. Async parts:
  `client(timeout)` + `send(&client, url, authorization, body)` (read gate batches on them).

## MCP server (`saengharness mcp memory`, `mcp_memory.rs`)
- Server name `repo-memory`; tools `mem_search`, `outline`, `unfold`.
- Added to the Claude `--mcp-config` by `hooks::mcp_config_args_with(.., Some(&MemoryMcp))`
  only when `memory_api::endpoint()` is set (`ClaudeEnv::mcp_args`). `--allowedTools` becomes
  comma-joined: `mcp__repo-memory__mem_search,…` (the `gemini-subagent` tool and its server left
  the config with the Gemini retirement, 2026-12-02).
- Env (set in the MCP config): `SAENGHARNESS_MEMORY_URL`, `SAENGHARNESS_MEMORY_TOKEN`,
  `SAENGHARNESS_MEMORY_PROJECT` (granted repo's `repo_identity` key), `SAENGHARNESS_REPO_ROOT`;
  optional `SAENGHARNESS_MEMORY_TIMEOUT_S` (default 20).
- mem_search: step 1 asks the backend for `max(limit, 100)` candidates (`CANDIDATE_WINDOW`), the
  title rerank in `SqliteBackend::search` reorders them, `index_rows` cuts to `limit`. Nulls dropped, `query` cut to 500 chars, `project` defaults to the env project,
  no `query` and no `continuation` -> error without a request. Text blocks joined `\n\n`;
  `isError` passes through. Failures are tool errors `mem_search failed: ...`: "not running this
  turn" (no URL), "unreachable at <url>", "answered <status>: <detail>", "not JSON", "no text".
- outline/unfold: path repo-relative or absolute; refused when no repo ("no repo is bound"),
  outside the repo (lexical, then again after `canonicalize` for symlinks), not a file, or over
  2,000,000 bytes. Rendering goes through trait `Folds`; production (`src/main.rs`) passes
  `CodegraphFolds` (`common::codegraph::render_{outline,unfold,available_symbols}`, closest list
  capped 1024 bytes); tests use `NoFolds` (every file "read it instead").
- Harness: the same tools in-process as `repo-memory__<tool>` (`harness_tools`, `harness_call`,
  env from `harness_env`); see [harness](harness.md#memory-tools).

## Read gate (`saengharness hook read-gate <context>`, `read_gate.rs`)
- `[memory] exclude_projects` match (`read_gate::excluded`, called by `claude_env::read_gate_context`, claude and harness alike): no context file, so no gate and no notes. INFO `op=memory.exclude where=read_gate`.
- `mem_search` (`MemSearch::with_exclude`, set by `ApiState::with_exclude` from `[memory] exclude_projects`) never discloses rows whose repo key matches a glob: dropped from the index, timeline context, details and continuation `selectedIds` (a selected excluded id answers `invalid_selection`), filtered before `limit`. Repo key only (stored rows carry no path, so path globs never match). INFO `op=memory.mem_search.exclude dropped=<n>` once per call that dropped rows.
- Claude PreToolUse `Read` hook, registered when `ClaudeEnv::settings_args` wrote
  `<session_dir>/read_gate.json` (`write_context`: needs a granted repo dir and setting
  `MEMORY_READ_GATE`, default false since 2026-11-16 (owner gate B, file guards off; was true):
  a `config.toml` that still says `true` keeps the gate, repair never rewrites a value). Context keys: `repo_root`, `project`, `worker_url`,
  optional `min_bytes` (`[memory] read_gate_min_bytes`, default 32768 via `min_bytes_setting`/`write_context_with`; 0 or absent = 1500), `max_outline_chars` (6000). No token in the file (`authorization`
  is `serde(skip)`): `respond(stdin, context, token, folds)` gets it from env
  `SAENGHARNESS_MEMORY_TOKEN` (`src/main.rs`); unset -> no header -> 401 -> read passes.
- Deny only when all hold: tool is `Read`, no real range (`covers_whole_file`: `offset` absent/null/<= 1 and `limit` absent/null/>= the file's line count, counted by `count_lines` in 64 KB chunks; `offset: 0, limit: 99999` is a full read; a failed count = pass, WARN `read-gate: line count failed`), file inside the repo, extension not in `UNGATED_EXTENSIONS` (md, toml, yaml, yml, json: codegraph has no parser for them, so the outline is always blank), size
  `min_bytes`..=2,000,000 bytes, by-file notes exist newer than the file's mtime, and `Folds::outline`
  returns non-blank text. Reason = size/lines, folded outline, up to 3 notes
  (`- YYYY-MM-DD [type] title`), "Search them with mem_search before reading the body."
- Inside the repo = `inside`/`relative` on `real` paths: `normalize`, then the deepest existing
  ancestor `dunce::canonicalize`d (symlinks and junctions resolved, no `\\?\` prefix) plus the
  not-yet-existing rest; component compare case-insensitive on Windows. A link inside the repo
  pointing outside is outside. `relative` returns on-disk case. Shared with `mcp_memory`.
- Notes request sends every path spelling: absolute, absolute with `/`, relative `/`, relative
  native separator; 3 s timeout.
- Batch payload (`tool_input.file_paths`): `{"notes":{<absolute path>: reason}}`. One
  current-thread runtime + one client per call (`fetch_notes`); per-path lookups run concurrently
  (`JoinSet`) under one 3 s deadline for the whole batch, so N paths cost about 3 s, not N x 3 s.
  Deadline hit: unfinished paths pass.
- Fail-open: bad stdin, missing context, no API, panic in the renderer -> empty output, exit 0.
- Harness: same gate in-process for `read_files` (`harness_notes`, env `SAENGHARNESS_READ_GATE`);
  see [harness](harness.md#read-gate).
- `read-gate: harness answer unreadable` WARN: batch answer without a `notes` object.

## Logs
- Hook and MCP lines land in the bot's `saengharness.log` via env `SAENGHARNESS_LOGS_DIR` ([logging](logging.md#tool-subprocesses-saengharness-hookmcpctxharness)).
- `memory-api: listening` INFO (port = bound port) | `bind failed` ERROR (port, error,
  outcome `boot stops`) | `request too large` WARN (reason, paths,
  projects) | `db open failed|segmenter rebuild failed|rejected|handler failed|by-file failed|server stopped` WARN
- `mcp: request|no reply|unknown tool|tool failed|method not found|line skipped|config written`
- `read-gate: denied|outline failed|notes failed|context write failed`
- `read-gate: batch checked` (INFO; `count` paths, `checked`, `noted`, `ms`), `read-gate: notes
  timed out` (WARN; `count`, `ms` = deadline, `outcome=allowed`)
- `memory-search: backend failed`

## Tests
`crates/bot/tests/{memory_api,mcp_memory,read_gate}.rs`, `crates/memory/tests/mem_search.rs`.
Live: `tests/smoke_memory.rs` ([smoke-memory](dev-scripts.md#smoke-memory)); confirmed 2026-10-22 with
the real claude CLI: it expands `${SAENGHARNESS_MEMORY_TOKEN}` in the `--mcp-config` env block, and
PreToolUse hooks inherit the CLI env (token + `SAENGHARNESS_LOGS_DIR`). The CLI shows a gate deny to
the model as `PreToolUse:Read hook error: <reason>`; it also sends `server/discover` (answered
method-not-found, harmless).
