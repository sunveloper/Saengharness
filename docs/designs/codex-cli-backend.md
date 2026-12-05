# codex CLI backend (ChatGPT through `codex app-server`)

Owner 2026-12-05 (task "Write design docs/designs/codex-cli-backend.md"): a new backend that drives
the unmodified OpenAI Codex CLI through its own JSON-RPC server `codex app-server`, as
nightly-labs/openbot does (`src/backend/app-server-client.ts`, `agent/codex-login.ts`,
`agent/thread-lifecycle.ts`, `agent/profile-generation.ts`). Re-implemented in Rust; openbot is
PolyForm Noncommercial, so no code is copied. The Anvil provider `chatgpt` (`[provider_chatgpt]`,
`bot::chatgpt_api`, [chatgpt](../chatgpt.md)) is a different thing and is NOT touched (owner 2026-12-05).

## Goals
- G1 Backend key `codex` (label `ChatGPT`) in `backend_taxonomy::BACKENDS` / `dispatch::BACKENDS`; a turn
  spawns `codex app-server` (stdio transport, the default) and speaks its JSON-RPC (one JSON object per
  line, no `jsonrpc` field).
- G2 Thread continuity: the codex `thread.id` is saved per thread (`codex_thread.txt` in the session
  dir); the next turn `thread/resume`s it, else `thread/start`s a new one.
- G3 Models and effort from the CLI: `model/list` (paged) feeds the dashboard selects; the pick goes in
  `thread/start` / `turn/start` (`model`, `effort`).
- G4 Sign-in through the CLI only: `!codex login` runs `account/login/start {type: "chatgptDeviceCode"}`
  on a short-lived app-server (fallback `codex login --device-auth`), posts the URL + user code; the bot
  never opens `$CODEX_HOME/auth.json` from this backend.
- G5 Tool trimming with the CLI's own documented config: `-c key=value` overrides on the command line
  and the `config` object of `thread/start`.
- G6 Usage: `thread/tokenUsage/updated` -> `TurnUsage`; `account/rateLimits/read` -> the 5h / 7d bars.
- G7 Terms guard: unmodified CLI, its supported app-server interface, its own sign-in, no token read or
  copy by this backend, no direct `chatgpt.com/backend-api` call, no account pool or rotation, never
  exposed as an OpenAI-compatible endpoint.

## Non-goals
- Any change to Anvil provider `chatgpt`, `bot::chatgpt_api`, `[provider_chatgpt]`, its profiles, its
  usage bars or `docs/chatgpt.md` content beyond one link line.
- Long-lived app-server pool (openbot keeps one per provider): one process per turn, like agy (ceiling:
  start-up ~1-2 s plus MCP start; upgrade path = keep the process per thread, later item).
- Dynamic tools (`item/tool/call`, openbot's own tool namespace), `turn/steer`, `thread/compact/start`,
  `item/tool/requestUserInput`, MCP elicitation, images: later items.
- Browser / API-key sign-in (`type: "chatgpt"` / `"apiKey"`); multiple accounts (`CODEX_HOME` per
  account).

## Measured (spike 2026-12-05, `codex-cli 0.173.0`, signed in with a Plus plan, this machine)
- `codex app-server --help`: `--listen <URL>` (`stdio://` default, `unix://`, `ws://IP:PORT`, `off`),
  `-c/--config key=value` (value parsed as TOML, else literal), `--enable/--disable <FEATURE>`,
  `generate-json-schema` (authoritative field shapes; step 1 stores its output as a fixture).
- `initialize {clientInfo: {name, title, version}, capabilities: {experimentalApi: true}}` ->
  `{userAgent, codexHome, platformFamily, platformOs}`; then notification `initialized {}`.
- `account/read {refreshToken: false}` -> `{account: {type: "chatgpt", planType: "plus", ...}, userId,
  requiresOpenaiAuth, workspaceRouting}`.
- `model/list {}` -> `{data: [{id, supportedReasoningEfforts[], isDefault, ...}], nextCursor}`; 10 models,
  default `gpt-6.2-sol`; efforts `low..ultra` per model.
- `account/rateLimits/read {}` -> `{ordinaryUsageAllowed, rateLimits: {limitId: "codex", primary:
  {usedPercent, windowDurationMins: 300, resetsAt}, secondary: {..., windowDurationMins: 10080}, credits}}`.
- `thread/start {cwd, model, sandbox: "read-only", approvalPolicy: "never", config: {web_search:
  "disabled"}}` -> `{thread: {id, sessionId, ...}, model, sandbox, approvalPolicy, reasoningEffort, ...}`.
- `turn/start {threadId, input: [{type: "text", text}], effort}` -> `{turn}`. Notifications in one turn:
  `thread/started`, `mcpServer/startupStatus/updated`, `turn/started`, `item/started`,
  `item/agentMessage/delta`, `item/completed` (`item.type = "agentMessage"`, `item.phase =
  "final_answer"`, `item.text`), `thread/tokenUsage/updated` (`tokenUsage.{total,last}.{inputTokens,
  cachedInputTokens, cacheWriteInputTokens, outputTokens, reasoningOutputTokens, totalTokens}`),
  `account/rateLimits/updated`, `turn/completed {threadId, turn: {id, status, items, error?}}`. No
  server request in a no-tool turn.

## Design
- Module `crates/bot/src/codex/` (new): `app_server.rs` (client), `login.rs`, `profile.rs` (offline
  model fallback + discovered-list cache), `config.rs` (overrides). Transport seam reused from agy:
  `agy::acp::{Launch, Conn, Spawn, Watchdog, spawn_program}` with `Program::Codex`; the JSON-RPC layer
  is its own (`AppServerClient<W: Write>`, reader thread + channel like `AcpClient`), since the method
  set, the missing `jsonrpc` field and the turn end (`turn/completed` notification, not a response)
  differ from ACP. No new crate.
- Spawn: `codex [-c <override>]... app-server`. Env = `runner::cli_env`, minus
  `CODEX_WINDOWS_REGISTERED_CORE` (case-insensitive; openbot removes it so a nested CLI does not attach
  to the parent's Windows core). `CODEX_HOME` passes through untouched.
- Handshake: `initialize` as measured (`clientInfo.name = "saengharness"`, `title = "Saengharness"`,
  version = crate version), then `initialized`. A `Watchdog` bounds the handshake.
- Thread: saved id -> `thread/resume {threadId, cwd, model?, approvalPolicy, sandbox, config}`; an error
  naming an archived thread -> `thread/unarchive {threadId}` then resume once; any other error -> WARN
  `next=thread/start`. New: `thread/start {cwd: <session dir>, model?, effort?, sandbox, approvalPolicy,
  config}`; save `thread.id`.
- Turn: `turn/start {threadId, input: [{type: "text", text}], model?, effort?}`; collect until
  `turn/completed` for that `threadId`:
  - Reply text: per-item map from `item/agentMessage/delta {itemId, delta}`; `item/completed`
    `agentMessage` replaces that item's text with `item.text`; items whose `phase` is `"commentary"` are
    dropped (openbot `profileCompletion`). Reply = non-commentary items joined with `\n\n` in order.
  - Progress: `item/started` / `item/completed` of `commandExecution`, `fileChange`, `mcpToolCall`,
    `webSearch` -> one progress line (type + short title), as agy tool updates.
  - Usage: last `thread/tokenUsage/updated` of the turn, `last` block: `inputTokens`,
    `outputTokens`, `cachedInputTokens` -> `cache_read`, `cacheWriteInputTokens` -> `cache_write_5m`,
    `reasoningOutputTokens` -> `reasoning`. No cost (subscription).
  - `turn.status == "completed"` = success; else `turn.error.message` = failure text.
  - `error` notification: `params.message` / `params.error.message`; `willRetry: true` = INFO log only;
    `codexErrorInfo == "usageLimitExceeded"` = usage-limit reply (`t!` th/en, with the reset from
    `account/rateLimits/read` when it answers).
  - Timeout `CODEX_TIMEOUT_MS`: `turn/interrupt {threadId, turnId}`, wait 10 s for `turn/completed`,
    then kill the process tree.
- Server-to-client requests (have `method` and `id`): `item/commandExecution/requestApproval` and
  `item/fileChange/requestApproval` -> `{decision: "accept"}`; `item/permissions/requestApproval` ->
  `{permissions: <params.permissions or {}>, scope: "turn"}`; legacy `execCommandApproval` /
  `applyPatchApproval` -> `{decision: "approved"}`; anything else -> error `-32601`. Each answer logged.
  With the default `approvalPolicy = "never"` none of these should arrive; the answers are a safety net.
- Sandbox and approvals (config, not code): `CODEX_SANDBOX = "workspace-write"` (values
  `read-only|workspace-write|danger-full-access`), `CODEX_APPROVAL_POLICY = "never"`. Same unattended
  stance as agy/claude: the CLI works in the thread's session dir.
- Tool trimming (G5), only the CLI's own config keys:
  - `-c` overrides from `CODEX_CONFIG_OVERRIDES` (list of `key=value` strings, passed verbatim, one
    `-c` each). Default `[]`.
  - `thread/start` / `thread/resume` `config` object built in `codex/config.rs` from defaults that match
    openbot's normal agent thread: `features.goals = false`, `features.request_permissions_tool = false`,
    `features.tool_suggest = false`, `features.recommended_plugins = false`,
    `tools.experimental_request_user_input.enabled = false` (the bot cannot answer user-input requests),
    `model_reasoning_summary = "auto"`. Plus `CODEX_WEB_SEARCH` (`"live"` default, `"disabled"`) ->
    `web_search`. `CODEX_DISABLED_FEATURES` (default `[]`, e.g. `["image_generation", "browser_use",
    "computer_use"]`) -> `features.<name> = false` each. Dotted keys sent as nested objects.
- Models (G3): `model/list` paged by `nextCursor` once per process start of a turn when the cache is
  older than 1 h; cached per bot process like agy's discovered list (one resolver, AGENTS.md "UI state
  comes from one source"). Offline fallback `codex::profile::MODELS` = the measured 10 ids. Config
  `CODEX_MODEL = ""` (CLI default), `CODEX_EFFORT = ""`. An effort the model does not list is dropped
  with a WARN.
- Usage bars (G6): `account/rateLimits/read` after each turn (same process, before it exits) -> stored
  per backend; renderer shows 5h (`primary`) and 7d (`secondary`) bars. The Anvil chatgpt bars are not
  changed; the two read different resolvers because they are different backends.
- Sign-in (G4): `!codex login` spawns `codex app-server`, `initialize`, `account/login/start {type:
  "chatgptDeviceCode"}` -> `{loginId, userCode, verificationUrl}`; posts URL + code (no paste button: the
  device flow finishes in the browser); waits for `account/login/completed` (or polls `account/read`
  every 5 s) up to `CODEX_LOGIN_TIMEOUT_S` (600); timeout -> `account/login/cancel {loginId}`. If
  `account/login/start` errors with method-not-found, fall back to `codex login --device-auth` and scrape
  URL + code from its output. `account/read` with no account or `requiresOpenaiAuth` and an
  auth error on `thread/start` / `turn/start` -> reply with the `!codex login` hint. `!codex logout` runs
  `codex logout`.
- Exit handling: app-server exit before `turn/completed` (code 0 included) = failure with the last
  stderr line (redacted); a malformed line = protocol error, kill, reply with the failure.
- Config keys (all in `config.example.toml`, read as `keys::NAME`): `CODEX_COMMAND = ""`,
  `CODEX_TIMEOUT_MS = 3600000`, `CODEX_MODEL = ""`, `CODEX_EFFORT = ""`,
  `CODEX_SANDBOX = "workspace-write"`, `CODEX_APPROVAL_POLICY = "never"`, `CODEX_WEB_SEARCH = "live"`,
  `CODEX_DISABLED_FEATURES = []`, `CODEX_CONFIG_OVERRIDES = []`, `CODEX_LOGIN_TIMEOUT_S = 600`.
- Dispatch: `retired::KEYS` drops `"codex"` (it becomes a live backend key; `!codex` switches the thread
  to it); `!chatgpt` is added as a shorthand alias to `codex`. Backend lists grow by one (`anvil,
  claude, agy, codex`, plus `grok` if that design lands first). Dashboard backend select, emoji map and
  profile panel show it.
- Logging: prefix `codex: app-server ...` with `method`, `id`, `ms`, `thread`, `turn`, `model`,
  `status`; prompt text, user code and URL query never logged.

## Implementation plan
1. Fixtures (owner machine, signed in; spike script under `spikes/`, gitignored): `codex app-server
   generate-json-schema` output (trimmed to the methods used) and recorded JSONL of `initialize`,
   `account/read`, `model/list`, `thread/start`, `turn/start` (reply), a turn with one command execution,
   `thread/resume`, `turn/interrupt`, an `error` notification, and `account/login/start` (cancelled at
   once) to `tests/fixtures/codex_app_server/*.jsonl`, redacted (userId, email, account ids, cwd,
   loginId, userCode). Files: fixtures, `docs/spikes.md` row.
2. Client: `crates/bot/src/codex.rs`, `crates/bot/src/codex/app_server.rs`, `crates/bot/src/codex/config.rs`,
   `crates/bot/src/lib.rs` (mod). Tests `crates/bot/tests/codex_app_server.rs` (+ `mod` in `tests/all.rs`):
   reply assembly (deltas, final replace, commentary dropped), usage mapping, approval answers, unknown
   request `-32601`, resume fallback (archived -> unarchive; other -> start), timeout -> interrupt, exit
   before completion, `usageLimitExceeded`; config object from keys.
3. Program + turn: `crates/common/src/process/program.rs` (`Program::Codex`, `codex_command`),
   `crates/bot/src/backends/codex_turn.rs`, `crates/bot/src/backends.rs` (explicit `codex` branch before the
   agy fall-through; `ProgramInputs`), `crates/bot/src/backend_taxonomy.rs`, `crates/bot/src/dispatch.rs`,
   `crates/bot/src/dispatch/commands.rs`, `crates/bot/src/retired.rs` (+ `crates/bot/tests/retired.rs`),
   `crates/bot/src/model_resolve.rs` (`CODEX`), `crates/bot/src/profile_panel.rs`,
   `crates/bot/src/capabilities.rs`, `crates/bot/src/dashboard.rs` (emoji), other `BACKENDS` users found by
   grep. Tests: `backends`, `backend_taxonomy`, `dispatch`, `dashboard`, `retired`, `codex_turn`.
4. Models + usage bars: `crates/bot/src/codex/profile.rs`, the dashboard/limits renderer. Tests:
   `codex_profile`, `dashboard` (bars from a recorded `account/rateLimits/read`).
5. Sign-in: `crates/bot/src/codex/login.rs`, `crates/bot/src/router/codex_login.rs`, `crates/bot/src/router.rs`,
   `crates/bot/src/lifecycle/wiring.rs`. Tests `crates/bot/tests/codex_login.rs` (device-code post, completion,
   timeout cancel, CLI fallback scrape).
6. Docs in the same changes: new `docs/codex-cli.md` (flow, methods, config, log lines, terms guard), one
   link line in `docs/chatgpt.md`, `docs/config.md`, `docs/dashboard.md`, README backends row,
   `assets/help.md` + `assets/help.en.md` (`!codex`, `!codex login`), `config.example.toml`, `TODO.md`
   section.

## Deviations (drift review 2026-12-05)
- No `account/read` pre-check before a turn: a signed-out CLI is caught by the auth error on
  `thread/start` / `turn/start`, whose failure text names `!codex login` (`backends/codex_turn.rs`).
  Saves one round trip per turn; add the pre-check only if an auth error turns out unclassified.
- Offline `codex::profile::MODELS` has 8 ids: the recorded `model/list` (fixture
  `handshake_account_models.jsonl`) returned 8, not the 10 seen in the design spike.
- Turn tests live in `crates/bot/tests/backends.rs` (scripted app-server), not a `codex_turn` module.
- Recordings in `tests/fixtures/codex_app_server/` (+ trimmed `schema.json`); login and a real
  `usageLimitExceeded` were not recorded (login forbidden on the signed-in machine, plan not spent):
  both covered by scripted tests only.
- `lib.rs` rename/backfill SQL had no `codex` mapping, so reviving the retired key needed no migration.

## Risks
- `codex app-server` is marked for IDE clients; methods behind `experimentalApi` can change per release.
  The client logs unknown notifications at DEBUG and fails a turn only on a missing `turn/completed`.
- Same ChatGPT login as the Anvil `chatgpt` provider: both spend one plan; no shared limiter.
- `approvalPolicy = "never"` + `workspace-write`: the CLI edits files in the session dir unattended.
- Backend key `codex` reuses a retired key: old stored threads with backend `codex` (if any) become live
  again; step 3 checks the rename/backfill SQL in `lib.rs` for a `codex` mapping first.

## Verification
- `cargo test -p bot --test all codex_app_server`
- `cargo test -p bot --test all codex_turn codex_login codex_profile`
- `cargo test -p bot --test all backends backend_taxonomy dispatch dashboard retired`
- `cargo check -p bot --all-targets`; `cargo xtask check-config`, `check-lang`, `check-silent`
- Manual (optional, AGENTS.md): one Discord turn on the test channel with `!codex`.
