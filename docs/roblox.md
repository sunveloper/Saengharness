# Roblox Studio MCP (`!tool on` bundle 🎮 Roblox Studio)

Owner 2026-11-07 (gates: Anvil only; tool shape C). Not a base tool: a thread gets it only while
`!tool on` has `roblox` picked ([dispatch](dispatch.md#tool)). Source: `crates/bot/src/roblox.rs`
(config, turn env, tool specs, gateway calls, result rendering), adapter `McpHostTool` (shared with
[computer](computer.md) since 2026-11-10) / `roblox_tools` in `src/harness_builtins.rs`, gateway `craft::Gateway` ([craft](craft.md#gateway-craftgateway)).

## Config (`[roblox]`, `config.example.toml`)
- `command` (`ROBLOX_COMMAND`) `'cmd.exe /d /c "cd /d %LOCALAPPDATA%\Roblox && .\mcp.bat"'`: shell-quoted
  (`shlex`, like `[craft] command`); cmd.exe expands `%LOCALAPPDATA%`. `""` = the bundle gives no tool
  (WARN `roblox: unlocked but no command; no tool this turn`); unbalanced quote = ERROR `roblox: command not parsed`.
- `direct` (`ROBLOX_DIRECT`): server tools the model sees as tools of their own, `roblox__<name>`.
  Default 10: `list_roblox_studios, get_studio_state, execute_luau, script_read, script_search,
  script_grep, multi_edit, inspect_instance, search_game_tree, screen_capture`. A name the server
  lacks = WARN `roblox: direct tool not on the server; skipped`.
- Read per turn (`harness_turn`): an edit applies from the next turn, no restart.

## Server facts (measured 2026-11-07, Studio `version-67c8b1dedbb74fed`)
- `mcp.bat` runs `Versions\<v>\StudioMCP.exe` (serverInfo `RobloxStudio` 1.0.0), a proxy to the
  running Studio. `initialize` 0.03 s, `tools/list` 2.8 s, 34 tools, ~80 KB of schemas (~20k
  tokens): why only `direct` is shown in full. The 10 direct + 3 gateway tools are ~21 KB.
- Most tools need `studio_id` from `list_roblox_studios` (`{"studios":[{"id","name"}]}`).
- Gotcha (confirmed): a fresh proxy answers `{"studios":[]}` for 2.5-4 s with Studio open (6/6
  starts; first live smoke failed on it). `roblox::run` retries an empty `list_roblox_studios`
  (direct or via `roblox__call`) every `WARM_UP_STEP` 500 ms up to `WARM_UP` 8 s; INFO
  `roblox: studio list warm-up tries= empty= ms=`. Env is not the cause (allowlist and full env
  behave the same once warm).
- `screen_capture {studio_id, capture_id}` returns one `image/jpeg` item (~237 KB base64).

## Tools the main agent gets
- Direct: `roblox__<name>` with the server's description and `inputSchema` (from the catalog).
- Gateway (always, even when the server is down): `roblox__find {query, limit}`,
  `roblox__schema {name}`, `roblox__call {name, args}`: same ranking, unknown-name text
  (`unknown roblox tool "x"; close: ...` / `; use roblox__find`) and catalog cache as craft.
- Sub-agents never get them (`agents::nested()`), like `browser`.
- Results (`roblox::render`): text items joined by `\n`, cut by `craft::cap` (10 000 head + tail);
  image items -> pictures; other items as JSON; `isError` -> `Error: <text>`. With pictures the
  output is a parts array and `Tool::media()` makes the loop send each picture as a user image
  message after the tool results (`harness::run`, `image::split_output`; was `read_files` only).

## Process + env
- Server starts lazily: on the first turn build when `direct` is set (catalog; cached in
  `<session>/roblox_catalog.json` keyed by argv, so later turns skip the 2.8 s `tools/list`),
  else on the first call. One server per harness process (= turn); dropped with it.
- A failed request (timeout `craft::TIMEOUT` 600 s, EOF, JSON-RPC error) drops the server; the
  next call restarts it; the model gets `Error: roblox: <reason>`.
- Child env: `craft::ENV_ALLOW` only (PATH, LOCALAPPDATA, ...): no bot token or API key.
- Turn env (bot -> harness): `SAENGHARNESS_ROBLOX_ARGV` (JSON argv), `SAENGHARNESS_ROBLOX_DIRECT`
  (csv), `SAENGHARNESS_ROBLOX_CATALOG` (cache path); set only when `roblox` is unlocked and the
  command parses.

## Logs
- Bot: WARN `roblox: unlocked but no command; no tool this turn`, ERROR `roblox: command not parsed`.
- Harness process (bot log via `log::init_tool`): INFO `roblox tools: offered tools= direct=`,
  INFO `roblox tools: called tool= error= images=`, ERROR `roblox: catalog failed`,
  ERROR `roblox: call failed`, ERROR `roblox: argv env unparsable`, gateway lines
  `mcp gateway: server started|catalog loaded|called` (`gateway=roblox`), ERROR
  `mcp gateway: server failed`.

## Tests
- `crates/bot/tests/roblox.rs` (config, env round trip, allowlist, specs, calls, images,
  warm-up retry, render), `backends::harness_turn_carries_the_roblox_server_when_unlocked`,
  `session::unlocked_tools_keep_known_bundles_and_clear_on_off`, `commands::tool_*`,
  `harness_builtins::roblox_*`, `agent_loop::a_media_host_tool_result_is_text_then_a_user_image_message`,
  `tools_image::split_output_gives_the_tool_text_and_one_image_message`.
- Smoke S11.145 `tests/smoke_tool_roblox.rs` (needs Studio open). Unverified: the `!tool on`
  card in Discord (the `.dev` channel equals the installed bot's channel, so no Discord post).
