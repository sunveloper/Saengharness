# grok CLI backend (Grok through `grok agent stdio`, ACP)

Owner 2026-12-05 (task "Write design docs/designs/grok-cli-backend.md"): a new backend `grok` that
drives the unmodified Grok Build CLI over the Agent Client Protocol, as nightly-labs/openbot does
(`src/backend/grok-client.ts`, `GROK_ACP_FLAVOR` in `src/backend/acp-flavor.ts`). Re-implemented in
Rust on top of the agy ACP client ([agy-acp-backend](agy-acp-backend.md)); openbot is PolyForm
Noncommercial, so no code is copied. The Anvil provider `grok` (`[provider_grok]`, `bot::grok_api`,
[grok](../grok.md)) is a different thing and is NOT touched (owner 2026-12-05).

## Goals
- G1 Backend key `grok` (label `Grok`) in `backend_taxonomy::BACKENDS` / `dispatch::BACKENDS`; a turn
  spawns `grok --no-auto-update --permission-mode default agent stdio` and speaks ACP (JSON-RPC 2.0,
  one JSON object per line) through `crates/bot/src/agy/acp.rs`.
- G2 Grok flavor of the ACP client: `authenticate` with an advertised method, usage from the prompt
  answer's `_meta.usage`, `empty response from model` turned into an owner-readable error, Grok
  failure texts classified.
- G3 Session continuity as agy: ACP `sessionId` saved per thread (`grok_acp_session.txt`), reopened with
  `session/resume` (advertised), else `session/load`, else `session/new`.
- G4 Models and effort from the CLI: `session/new` `configOptions` select `model` (category `model`) and
  `reasoning_effort` (category `thought_level`), set with `session/set_config_option`.
- G5 Sign-in through the CLI only: `!grok login` runs `grok --no-auto-update login --device-auth`, posts
  the device URL + code to Discord; the bot never opens `~/.grok/auth.json` from this backend.
- G6 Feature switches: `GROK_FEEDBACK_ENABLED`, `GROK_WORKFLOWS`, `GROK_TURN_SUMMARY`,
  `GROK_CLAUDE_SKILLS_ENABLED` set to `0` in the child env unless the owner set the env var or the
  matching key exists in a Grok config layer (openbot `grokFeatureEnvironment`). 2 more added
  2026-12-05 by [cli-tool-trimming](cli-tool-trimming.md): `GROK_IMAGE_GEN`, `GROK_VIDEO_GEN`.
- G7 Terms guard: unmodified CLI, its supported stdio agent mode, its own sign-in, no token read or copy
  by this backend, no direct `cli-chat-proxy.grok.com` call, no account pool or rotation, never exposed
  as an OpenAI-compatible endpoint.

## Non-goals
- Any change to Anvil provider `grok`, `bot::grok_api`, `[provider_grok]`, `[profile_grok*]`, its
  usage bar (`Backends::grok_limits`) or `docs/grok.md` content beyond one link line.
- Media generation (`--deny` non-media tools), profile generation (`--tools=`), steering
  (`_x.ai/interject`), plan approval (`x.ai/exit_plan_mode`), user questions
  (`x.ai/ask_user_question`), MCP elicitation: later items.
- `_x.ai/billing` usage bar for the backend: later item (the Anvil weekly bar already reads the same
  account; one resolver must be decided first).
- Long-lived process pool: one `grok agent stdio` process per turn, like agy (ceiling: start-up cost,
  measured ~1-2 s with CLI 1.0.97).
- Multiple Grok accounts (`GROK_HOME` per account).
- Tool trimming beyond the documented switches below (Grok `--deny <rule>` / `--disallowed-tools`).

## Measured (spike 2026-12-05, `grok 1.0.97`, signed in, this machine)
- `initialize` answer: `protocolVersion 1`; `agentCapabilities.loadSession = true`;
  `sessionCapabilities = {list, resume, close}`; `authMethods = [cached_token, grok.com]`;
  no `agentInfo`; version in `_meta.agentVersion`; `_meta.modelState.availableModels` =
  `grok-4.7`, `grok-4.7-build-fast`, `grok-4.6`, `grok-4.5`.
- `authenticate {methodId: "cached_token"}` = ok. `session/new` = `{sessionId, models, configOptions,
  _meta}`; `configOptions` ids `model` (category `model`) and `reasoning_effort` (category
  `thought_level`); `models.availableModels[]._meta.reasoningEfforts[]` lists efforts per model.
- `session/set_config_option {configId: "model", value: "grok-4.7-build-fast"}` = ok.
- `session/prompt` result = `{stopReason: "end_turn", _meta}`; NO top-level `usage`. `_meta.usage` =
  `{inputTokens, outputTokens, totalTokens, cachedReadTokens, cacheCreationTokens, reasoningTokens,
  modelCalls, apiDurationMs, costUsdTicks, modelUsage{<model>: {...}}}`, plus `numTurns`.
- `session/update` kinds seen: `agent_message_chunk` (the reply), `available_commands_update`,
  `model_changed`, `config_option_update`, `response_completed`, `turn_completed`. Extension
  notifications: `_x.ai/session_notification`, `_x.ai/session/prompt_complete`,
  `_x.ai/session/setup`, `_x.ai/models/update`, `_x.ai/mcp_initialized`, `_x.ai/settings/update`, ...
  (ignored, DEBUG log only).
- `_x.ai/billing {}` answers `{config, subscription_tier}` (not used yet).
- `grok login --device-auth` (alias `--device-code`) exists; `grok logout` exists.

## Design
- Shared client, per-CLI flavor. `crates/bot/src/agy/acp.rs` gains `pub enum Flavor { Agy, Grok }` (no
  trait: two implementations, `match` at the few differing points), stored on `AcpClient` and on
  `Launch`. Log prefix stays per backend: the `spawn_log!` macro grows a third arm
  (`grok: acp <event>`); `AcpClient` log lines take the prefix from the flavor (`agy: acp ...` /
  `grok: acp ...`). Differences:
  - `initialize`: version from `agentInfo.version`, else `_meta.agentVersion` (Grok).
  - Grok only: after `initialize`, `authenticate {methodId}` with `GROK_AUTH_METHOD` logic: `xai.api_key`
    when env `XAI_API_KEY` is set AND advertised, else `cached_token` when advertised, else skip.
    The bot does not check `auth.json` for existence (openbot does; we avoid any file read).
    `authRequired` from `authenticate` or `session/new` = sign-in reply (G5).
  - Session `_meta`: Agy sends `_meta.antigravity.disabledTools`; Grok sends no `_meta`.
  - Prompt usage: Agy reads `result.usage`; Grok reads `result._meta.usage` (fallback `result.usage`).
    Mapping into `TurnUsage`: `inputTokens`, `outputTokens`, `cachedReadTokens` -> `cache_read`,
    `cacheCreationTokens` -> `cache_write_5m`, `reasoningTokens` -> `reasoning`; `costUsdTicks` ->
    `reported_cost = ticks / 1e10` USD (1 tick = 1e-10 USD; measured 697680000 ticks for 18.5k input
    tokens = 0.07 USD; confirm in step 1, else leave cost unset).
  - Empty answer: a JSON-RPC error whose message matches `\bempty response from model\b`, or
    `stopReason` `end_turn` with empty text and no tool update, becomes `Failure::EmptyAnswer` (new
    variant) unless the turn showed a plan or compaction update; reply text
    `t!(th: "Grok ไม่ตอบอะไรกลับมา ลองส่งใหม่", en: "Grok returned no answer; send it again")`.
    The agy flavor keeps its own behaviour (no change).
  - Failure classes for Grok: `classify_failure` keeps the shared network/429/5xx/model patterns;
    Grok adds `retry_state` notices from `_x.ai/session_notification` (`update.sessionUpdate =
    "retry_state"`, `type = "retrying"`) as an INFO log `grok: acp retrying attempt=<n>
    max=<m> error_type=<t>`; no reply change.
  - `restoreFailure`: a reopen error `-32603` with `data.code = "FS_NOT_FOUND"` = the session is gone:
    open new (already the agy fallback path; logged as `next=session/new`).
  - Agent requests: `session/request_permission` uses the shared `permission_answer` (allow_always,
    else allow_once). `x.ai/ask_user_question`, `x.ai/exit_plan_mode`, `x.ai/mcp/elicit`: answered with
    `-32601` like any unknown request (non-goal for now; logged WARN with the method).
- Turn wiring: `crates/bot/src/backends/grok_turn.rs` (new) mirrors `backends/agy_turn.rs`: build
  `Launch` (`Program::Grok`, args `GROK_ARGS`, cwd = thread session dir, env = `runner::cli_env` +
  `grok_feature_env` + `GROK_OAUTH2_REFERRER` not set), `Watchdog` for the handshake, `open_session`,
  `apply_pick`, `prompt`, save session id, `reply_text` / `failure_text`. Shared helpers in
  `agy_turn.rs` that are not agy-specific move to a small `backends/acp_turn.rs` only if the duplicate
  would exceed ~40 lines; otherwise duplicate (YAGNI).
- Program: `common::process::Program::Grok` resolved from `GROK_COMMAND` (empty = `grok` on PATH), as
  `Program::Agy` from `AGY_COMMAND`.
- Args: `GROK_ARGS = ["--no-auto-update", "--permission-mode", "default", "agent", "stdio"]`.
  `--permission-mode default` makes the CLI ask the bot before a tool that needs approval; the bot
  answers with `permission_answer` (same stance as agy). Tool trimming: `GROK_DENY_TOOLS` (default
  `["send_feedback"]`; widened to 9 entries 2026-12-05 by [cli-tool-trimming](cli-tool-trimming.md)) becomes one `--deny <tool>` per entry before `agent`; empty = none.
- Feature env (G6), `crates/bot/src/grok/features.rs` `grok_feature_env(env, grok_home) ->
  Vec<(String, String)>`: switches `features.feedback` / `GROK_FEEDBACK_ENABLED`, `workflows.enabled` /
  `GROK_WORKFLOWS`, `features.turn_summary` / `GROK_TURN_SUMMARY`, `compat.claude.skills` /
  `GROK_CLAUDE_SKILLS_ENABLED`, `features.image_gen` / `GROK_IMAGE_GEN`, `features.video_gen` /
  `GROK_VIDEO_GEN` (last two from cli-tool-trimming). Layers read: `<grok_home>/managed_config.toml`,
  `<grok_home>/config.toml`, env `GROK_CONFIG_PATH` (TOML, or JSON when it ends `.json`), env
  `GROK_CONFIG` (inline JSON). These are CLI settings files, not credentials (`auth.json` is never
  read). A switch gets `"0"` when its env var is unset/blank AND no layer has the dotted key. A layer
  that fails to parse = return no switches (do not override what we cannot read), WARN log with the
  file. `grok_home` = env `GROK_HOME`, else `~/.grok` (same rule as `grok_api` token path; reuse its
  helper if it is a pure path function, without touching `grok_api`). Also
  `GROK_MCP_STARTUP_TIMEOUT_SECS` is not set (we pass `mcpServers: []`).
- Models: `crates/bot/src/grok/profile.rs` `MODELS` = the measured list (`grok-4.7`,
  `grok-4.7-build-fast`, `grok-4.6`, `grok-4.5`) as the offline fallback; efforts `low|medium|high|xhigh`
  fallback. The live list from `session/new` is cached per process exactly as agy's discovered list
  (same resolver shape, AGENTS.md "UI state comes from one source"). Config `GROK_MODEL` (default `""` =
  CLI default) and `GROK_EFFORT` (default `""`).
- Sign-in (G5): `!grok login` (`crates/bot/src/grok/login.rs`, router `crates/bot/src/router/grok_login.rs`)
  spawns `grok --no-auto-update login --device-auth`, scrapes the verification URL and user code from
  its stdout/stderr (regex, redacted in logs), posts them (no paste button: device flow completes in
  the browser), waits for exit (timeout `GROK_LOGIN_TIMEOUT_S`, default 600), replies done/failed with
  the exit code. `authRequired` in a turn replies with the `!grok login` hint (`t!` th/en).
  `!grok logout` runs `grok --no-auto-update logout`.
- Config keys (all in `config.example.toml`, read as `keys::NAME`): `GROK_COMMAND = ""`,
  `GROK_TIMEOUT_MS = 3600000`, `GROK_MODEL = ""`, `GROK_EFFORT = ""`,
  `GROK_DENY_TOOLS = ["send_feedback"]`, `GROK_LOGIN_TIMEOUT_S = 600`. Feature env vars are the CLI's
  own env names, passed through, not bot config keys.
- Dispatch: `retired::KEYS` drops `"grok"` (it now is a live backend key); `!grok` switches the thread
  to backend `grok`. `dispatch::BACKENDS` / `backend_taxonomy::BACKENDS` become 4 entries
  (`anvil, claude, agy, grok`; label `Grok`). Dashboard backend select and profile panel show it.
- Logging: prefix `grok: acp ...` with `method`, `id`, `ms`, `code`, `session`, `model`; prompt text,
  device code and URL query never logged (URL host only).

## Implementation plan
1. Fixtures (owner machine, CLI signed in; one coder with a spike script under `spikes/`, gitignored):
   record `initialize`, `authenticate`, `session/new`, `session/set_config_option`, `session/prompt`
   (reply + one tool call + permission request), `session/resume`, and an `authRequired` run (with
   `GROK_HOME` pointed at an empty dir) to `tests/fixtures/grok_acp/*.jsonl`, redacted (hostname,
   agentId, agentInstanceId, email, cwd). Confirm the `costUsdTicks` unit. Files: fixtures,
   `docs/spikes.md` row.
2. Flavor in the ACP client: `crates/bot/src/agy/acp.rs` (`Flavor`, authenticate, `_meta.usage`,
   `EmptyAnswer`, version from `_meta`, log prefix). Tests `crates/bot/tests/agy_acp.rs` stay green
   unchanged; new `crates/bot/tests/grok_acp.rs` (+ `mod grok_acp;` in `tests/all.rs`) drives the
   fixtures: reply text, usage mapping, empty-answer error, authenticate method choice, reopen with
   `FS_NOT_FOUND` fallback, unknown `x.ai/*` request refused.
3. Feature env: `crates/bot/src/grok.rs` + `crates/bot/src/grok/features.rs`; `toml` dependency via
   workspace (already used by `common`). Tests in `grok_acp.rs` or `grok_features.rs`: unset env + no
   layer = all four `0`; env set = untouched; key in `config.toml` layer = untouched; broken layer =
   none set.
4. Program + turn: `crates/common/src/process/program.rs` (`Program::Grok`, `grok_command` input),
   `crates/bot/src/backends/grok_turn.rs`, `crates/bot/src/backends.rs` (route backend `grok`),
   `crates/bot/src/backend_taxonomy.rs`, `crates/bot/src/dispatch.rs`, `crates/bot/src/retired.rs`,
   `crates/bot/src/model_resolve.rs` (`GROK` pick), `crates/bot/src/profile_panel.rs`,
   `crates/bot/src/grok/profile.rs`. Tests: `backends`, `backend_taxonomy`, `dispatch`, `dashboard`,
   `grok_turn` (scripted spawn as `agy_turn`).
5. Sign-in: `crates/bot/src/grok/login.rs`, `crates/bot/src/router/grok_login.rs`, `crates/bot/src/router.rs`,
   `crates/bot/src/dispatch/commands.rs`. Tests `crates/bot/tests/grok_login.rs` (URL/code scrape from a
   recorded device-auth output, timeout, exit code mapping).
6. Docs in the same changes: new `docs/grok-cli.md` (backend page: flow, flavor differences, config,
   log lines, terms guard), one link line in `docs/grok.md` ("the `grok` backend is a different path:
   [grok-cli](grok-cli.md)"), `docs/config.md`, `docs/dashboard.md`, README backends row,
   `assets/help.md` + `assets/help.en.md` (`!grok`, `!grok login`), `config.example.toml`, `TODO.md`
   section.

## Deviations (drift review 2026-12-05)
- Recordings (grok 1.0.97, redacted) moved from inline consts in `crates/bot/tests/grok_acp.rs` to
  `tests/fixtures/grok_acp/{signed_in_new_prompt,signed_in_resume_tool,signed_in_resume_gone,auth_required}.jsonl`
  on 2026-12-05 (`{dir, msg}` lines as in `tests/fixtures/agy_acp/`).
- `costUsdTicks` unit confirmed: 1 tick = 1e-10 USD (two turns matched Grok 4.7 Fast pricing exactly).
- Grok `inputTokens` includes cached reads: `TurnUsage.tokens.input = inputTokens - cachedReadTokens`;
  `modelCalls` maps to `calls`.
- `authenticate` with an unadvertised method gets no answer from the CLI: the client skips it then.
- Version fallback `_meta.agentVersion` applies to both flavors (harmless for agy).
- `!grok login` URL/code scraper is built on a made-up sample; not yet checked against a real
  `grok login --device-auth` run (the machine is signed in).

## Risks
- Grok's ACP extensions (`_meta.usage`, `x.ai/*`) are undocumented; a CLI update can rename them. The
  client degrades: no usage, unknown requests refused, turn still answered.
- `--no-auto-update` pins the CLI the owner installed; updates are the owner's (`grok update`).
- Same account as the Anvil `grok` provider: both spend the one SuperGrok plan; no shared limiter.
- `--permission-mode default` + auto-allow = the CLI runs its tools in the session dir unattended, as
  agy does today.

## Verification
- `cargo test -p bot --test all grok_acp`
- `cargo test -p bot --test all agy_acp` (unchanged agy behaviour)
- `cargo test -p bot --test all grok_turn grok_login`
- `cargo test -p bot --test all backends backend_taxonomy dispatch dashboard`
- `cargo check -p bot --all-targets`; `cargo xtask check-config`, `check-lang`, `check-silent`
- Manual (optional, AGENTS.md): one Discord turn on the test channel with `!grok`.
