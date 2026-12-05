# agy ACP backend (Gemini through `agy acp`)

Owner 2026-12-04, gate answer B: a new backend that drives the unmodified Antigravity CLI through the
Agent Client Protocol (ACP), as nightly-labs/openbot does. Study: [agy-api](../agy-api.md#terms-compliant-path-study-of-nightly-labsopenbot-2026-12-04).

## Goals
- G1 Backend key `agy` (label Gemini) is back in `backend_taxonomy::BACKENDS` / `dispatch::BACKENDS`;
  a turn spawns `agy acp` and talks JSON-RPC 2.0 (newline-delimited JSON over stdio).
- G2 Session continuity: the ACP `sessionId` is saved per thread; the next turn reopens it
  (`session/load`, else `session/resume`, as `initialize` advertises), else opens a new one.
- G3 Model list from the CLI: `session/new` answer (`models` / config options) is the source of the
  Gemini model and effort selects; a pick is sent with the method the CLI advertises.
- G4 Auth through the CLI only: an `authRequired` answer becomes a Discord reply with the CLI's own
  sign-in (`agy acp --login`, link-only), never a token read.
- G5 Terms guard (https://antigravity.google/terms): unmodified CLI, supported interface (ACP), no
  token read or copy, no Cloud Code (`cloudcode-pa`, `v1internal`) call, no account pool or rotation,
  never served as an OpenAI-compatible provider for Anvil or any external loop.

## Non-goals
- `/usage` quota reading (`agy -p /usage --output-format json`): later item, own design.
- Long-lived process pool: one `agy acp` process per turn (ceiling: start-up cost per turn).
- Re-enabling the `gemini-subagent` MCP tool or `agy_api`; `agy_api` stays deleted.
- Removing the retained stream-json code (`crates/bot/src/agy/{run,stream,watch}.rs`): untouched.
- Multiple Google accounts per host.

## Design
- Transport `crates/bot/src/agy/acp.rs`: `AcpClient<R: BufRead, W: Write>` with id counter,
  `request(method, params) -> Result<Value, AcpError>`, notifications handled while a request waits.
  Generic over reader/writer so tests drive it with an in-memory scripted agent; no new crate
  (`serde_json` + `std::process`). `AcpError` keeps JSON-RPC `code`, `message`, `data`.
- Handshake: `initialize {protocolVersion: 1, clientInfo: {name: "saengharness", version},
  clientCapabilities: {fs: {readTextFile: false, writeTextFile: false}, terminal: false}}`: the CLI
  uses its own tools. Read `agentCapabilities.loadSession`, `authMethods`.
- Session: `session/new {cwd: <session dir>, mcpServers: []}` or reopen with the saved id
  (`agy_acp_session.txt` in the session dir). Reopen error = log WARN, open new, save the new id.
- Turn: `session/prompt {sessionId, prompt: [{type: "text", text}]}`; collect
  `session/update` notifications: `agent_message_chunk` text = reply, `tool_call`/`tool_call_update`
  = progress line (title, status), `usage_update` = `TurnUsage`. `stopReason` ends the turn.
- Agent-side requests: `session/request_permission` answers the first `allow_always`, else
  `allow_once` option (same stance as today's `--dangerously-skip-permissions`); log each answer.
  Unknown request: JSON-RPC error `-32601`.
- Timeout `AGY_TIMEOUT_MS`: send `session/cancel`, wait 5 s, kill the process tree.
- Auth: `authRequired` (`-32000`) on `session/new` or `session/prompt` = reply text (`t!` th/en) with
  the sign-in steps; `!agy login` runs `agy acp --login` with `SSH_CONNECTION` set (link only), posts
  the link, and takes the pasted code on stdin. The token file is never opened.
- Command: `AGY_COMMAND` via `resolve_agy_command` (unchanged); argv `acp`. No `--app-data-dir`,
  so the CLI's own sign-in (`~/.gemini/antigravity-cli`) is shared with the terminal CLI.
- Models: `agy::profile::MODELS` stays as the offline fallback; the discovered list is cached per
  process for the dashboard selects (one resolver, per AGENTS.md "UI state comes from one source").
- Logging: prefix `agy: acp ...` (`op=` fields: `method`, `id`, `ms`, `code`, `session`); prompt text
  and sign-in links never logged.

## Implementation plan
1. Spike (owner's machine, CLI signed in): record one `initialize`, `session/new`, `session/prompt`,
   `session/load` exchange to `tests/fixtures/agy_acp/*.jsonl` (redacted). Confirms model method
   names and update kinds. Files: fixtures, `docs/spikes.md` row.
2. Transport + handshake + session + turn: `crates/bot/src/agy/acp.rs`, `crates/bot/src/agy.rs`
   (mod line). Tests `crates/bot/tests/agy_acp.rs` (scripted agent: reply text, tool updates,
   permission answer, reopen fallback, timeout cancel, `authRequired`).
3. Wiring: `backends/agy_turn.rs` `run_agy` calls the ACP turn; `backend_taxonomy.rs`,
   `dispatch.rs` add `agy`; `profile_panel::provider_shown` / dashboard show Gemini. Tests:
   `backends`, `backend_taxonomy`, `dashboard`, `agy_turn`.
4. Models: discovered list feeds the dashboard selects and the pick reaches the CLI. Tests:
   `dashboard`, `agy_acp` (model set call).
5. Sign-in: `!agy login` command and the `authRequired` reply. Tests: `agy_acp`, `dispatch` help.
6. Docs in the same changes: `docs/agy.md` (ACP section, log lines), `docs/agy-api.md` (status),
   README backends row, `assets/help{,.en}.md`, `config.example.toml` comment on `AGY_COMMAND`.

## Deviations (drift review 2026-12-05)
- Reopen prefers `session/resume` over `session/load` when both are advertised (`agy/acp.rs`): resume
  does not replay history, so a turn reads only its own updates. Fallback order otherwise as designed.
- Spike confirmed signed in (2026-12-05, CLI 1.5.24, [spikes](../spikes.md#agy-acp-2026-12-04);
  fixtures `tests/fixtures/agy_acp/signed_in_*.jsonl`): `session/new|resume|load` carry both
  `models.availableModels` (model x effort ids) and `configOptions` selects `model` + `thought_level`
  (`low|medium|high|xhigh`) + `mode`; the client uses `configOptions`. Set = `session/set_config_option`
  (`session/set_model` also accepted). Prompt `usage`: `inputTokens`, `outputTokens`, `cachedReadTokens`,
  `cachedWriteTokens`, `thoughtTokens`, `totalTokens`; `usage_update` = `{used, size}`, no cost. Both
  `loadSession` and `resume` advertised and working; load replays history, resume does not. No client change.

## Verification
- `cargo test -p bot --test all agy_acp`
- `cargo test -p bot --test all agy_turn`
- `cargo test -p bot --test all backends backend_taxonomy dashboard`
- `cargo check -p bot --all-targets`; `cargo xtask check-config`, `check-lang`
- Manual: one Discord turn on the test channel with backend `agy` (optional, per AGENTS.md).
