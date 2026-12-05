# CLI backend tool trimming toward the Anvil tool set

Owner 2026-12-05 (gate answer A): narrow the tools the CLI backends give their model to roughly the
Anvil coder set (`crates/harness/src/roles.rs`: read, glob, search, shell, web search, skill, write,
edit, sub-agent), to cut tool-schema tokens and tool-choice complexity. Only the switches each CLI
documents; no binary patch, no prompt text. Scope this round: claude and codex. grok and agy wait
for a live recording of their tool names (next round).

## Goals
- T1 claude: allow-list through the CLI's `--tools <comma list>` (built-in tools only; `""` = none,
  `default` = all). New key `CLAUDE_TOOLS` (`[claude] tools`); `[]` = no flag (CLI default set).
  Default (owner revise 2026-12-05: keep `TodoWrite`, `WebFetch`, `AskUserQuestion`, `TaskStop`):
  - Anvil twins: `Bash, Read, Edit, Write, Glob, Grep, WebSearch, Skill, Task`.
  - Owner keeps: `TodoWrite, WebFetch, AskUserQuestion, TaskStop`.
  - Recommended keeps: `Monitor` (reads a background `Bash`; pairs with `TaskStop`), `ToolSearch`
    (loads deferred MCP tool schemas: without it the bot's injected MCP tools can go unreachable),
    `SendMessage` (continues a `Task` sub-agent).
  - Dropped: `PowerShell` (`Bash` covers the shell), `NotebookEdit`, `EnterPlanMode`/`ExitPlanMode`,
    `EnterWorktree`/`ExitWorktree` (the bot owns worktrees), `SendToProject`, `SendToProjectContext`,
    `McpTaskCheck`, and everything `CLAUDE_DISALLOWED_TOOLS` already denies.
  - Gotcha: `TodoWrite` and `WebFetch` are absent from the recorded CLI 2.1.334 init `tools`
    (`tests/fixtures/claude_sdk/init_tool_allow.jsonl`; web fetch shows only as agent `web-fetch`).
    Step 2's live init decides: a name the CLI rejects or does not list stays out of the default and
    goes into Deviations; the `web-fetch` agent still reaches fetch through `Task`.
- T2 claude: the existing deny list `CLAUDE_DISALLOWED_TOOLS` stays (it also trims `Skill(x)` /
  `Agent(x)` permission rules the allow-list cannot express); entries naming a tool outside the
  allow-list become redundant but harmless.
- T3 claude MCP: tools the bot injects (`--mcp-config`, `--allowedTools mcp__...`, `hooks.rs`) keep
  working: `--tools` limits built-ins only. Verified by the recorded init `tools` list.
- T4 codex: `CODEX_DISABLED_FEATURES` default
  `["image_generation","browser_use","computer_use","apps","sleep_tool"]` (owner revise 2026-12-05:
  asked what to keep; `codex features list`, CLI 0.173.0, all five `stable true`).
  - Kept on, Anvil twins: `shell_tool` + `unified_exec` (shell; `run_terminal_command`/`task_output`),
    `view_image` (`read_files` returns images), `skill_search` (`skill`), `multi_agent`
    (deprecated, still `true`; `agent`, same reason claude keeps `Task`). Web search stays on
    `CODEX_WEB_SEARCH`.
  - Kept on, not model tools (no token saving): `hooks` (the owner's `~/.codex` hooks), `plugins`
    (skills may ship as plugins).
  - Already off by CLI default or by `codex/config.rs`: `memories`, `multi_agent_v2`, `goals`,
    `tool_suggest`, `recommended_plugins`, `request_permissions_tool`, request-user-input.
  - Dropped: `image_generation`, `browser_use` (Anvil has `browser` only on a separate agent),
    `computer_use`, `apps` (ChatGPT connectors), `sleep_tool`.
  - A name the CLI lacks is dropped from the default with a note in Deviations.
  - Measured 2026-12-05 (codex 0.173.0, `gpt-6-luna`, effort low, sandbox read-only, fresh thread,
    one-word turn, `thread/tokenUsage/updated` `last.inputTokens`, cache 0): all five off 12752;
    all five on 13829 (+1077, +8.4%). One on at a time: `image_generation` +537, `apps` +453,
    `sleep_tool` +87, `browser_use` 0, `computer_use` 0 (no schema sent in this setup; they may add
    tokens on another OS/sandbox or once a browser/plugin is present). The cost repeats every model
    call of a turn, mostly as cached input after the first.

## Round 2: grok and agy (live check 2026-12-05, proposal, not implemented)
Raw logs in `spikes/grok_tools/`, `spikes/agy_tools/` (gitignored); facts in
[spikes](../spikes.md#cli-tool-trimming-live-checks-2026-12-05).

### grok 1.0.97 (`grok-4.7` / `grok-4.7-build-fast`)
- Built-in tools (model self-report, `tool_count=27` in `--debug-file` plus deferred ones):
  `web_search, open_page, open_page_with_find, x_user_search, x_semantic_search, x_keyword_search,
  x_thread_fetch, run_terminal_command, read_file, search_replace, list_files|list_dir, grep,
  kill_command_or_subagent, todo_write, get_command_or_subagent_output, spawn_subagent,
  scheduler_create, scheduler_delete, scheduler_list, monitor, search_tool, use_tool, workflow,
  enter_plan_mode, exit_plan_mode, ask_user_question, send_feedback, web_fetch, image_gen,
  image_edit, image_to_video, reference_to_video, write`. Plus 10 managed-MCP `tasks__*` tools
  (`Fetched managed MCP gateway tool catalog count=10`). ACP `tool_call` `_meta."x.ai/tool".name`
  observed: `read_file`, `search_tool` (namespace `grok_build`).
- Cost (debug `session_context_snapshot`): `tool_definitions_tokens=9662`, `skills_tokens=4010`,
  `system_prompt_tokens=1209`; one-word turn `inputTokens=18514`.
- Switch results (tool_definitions_tokens / turn inputTokens):
  - `grok agent stdio --tools ...` and `grok agent --tools ...`: rejected, `error: unexpected argument '--tools' found`.
  - Global `grok --tools read_file,write ... agent stdio`: accepted, ignored (9662 / 18514; model still lists every tool).
  - `--disallowed-tools image_gen,image_edit,image_to_video,reference_to_video`: ignored (9661 / 18514).
  - `--deny image_gen`: permission rule only, schema stays (9661).
  - `--disable-web-search`: honored (9534 / 17898, -616 input tokens); also removes `web_fetch`.
- Proposal: no allow-list possible on `agent stdio`. Extend `GROK_DENY_TOOLS` default from
  `["send_feedback"]` to `["send_feedback", "scheduler_create", "scheduler_delete", "scheduler_list",
  "workflow", "image_gen", "image_edit", "image_to_video", "reference_to_video"]` (same group
  claude denies: scheduling, workflows, media). Behaviour guard only: saves no schema tokens. Keep
  web search on (Anvil has `web_search`/`read_url`). Implemented 2026-12-05 (GD1).
- Managed `tasks__*` MCP (checked 2026-12-05, 1.0.97):
  - `grok mcp list` = `No MCP servers configured`; `grok inspect` = `MCP Servers (None)`. Nothing to
    `grok mcp disable`: the tools come from the managed gateway, not a configured server.
  - The binary holds env switches `GROK_MANAGED_MCPS_ENABLED`, `GROK_MANAGED_MCP_GATEWAY_TOOLS_ENABLED`
    (config keys `managed_mcps_enabled`, `managed_mcp_gateway_tools_enabled`).
  - Re-measured with fresh `agent stdio` sessions: no `gateway tool catalog` log line, `mcp_tokens=0`,
    `tool_count=27` and the model reports no `tasks__*` tool, with or without either switch at `0`
    (turn `inputTokens` 18534 / 18531 / 18534). The earlier 10-tool catalog appeared once and does
    not reproduce; the tools cost no tokens now. No change proposed.
- Found in the same pass, real schema savings (`tool_definitions_tokens`, debug log):
  `GROK_IMAGE_GEN=0` + `GROK_VIDEO_GEN=0` drop 9661 to 7630 (-2031, `tool_count` 27 to 24);
  `GROK_CLAUDE_SKILLS_ENABLED=0` (already set by `grok/features.rs`) drops `skills_tokens` 4010 to
  1969. Proposal: add `GROK_IMAGE_GEN` and `GROK_VIDEO_GEN` to `grok/features.rs` (set `0` unless
  the owner set them), which makes the media `--deny` entries redundant but harmless.
  Implemented 2026-12-05 (GF1): config keys `features.image_gen` / `features.video_gen` (the
  binary's settings table; `image_gen_enabled` / `video_gen_enabled` are internal names).

### agy 1.5.24 (`gemini-4-carbon`)
- Built-in tools (model self-report): `ask_question, define_subagent, edit_file, invoke_subagent,
  manage_subagents, manage_task, read_file, run_command, run_workflow, schedule, search_web,
  send_message, swarm, update_steps, write_file`. ACP `tool_call` carries a top-level `name`
  (observed `read_file`, `kind: read`).
- `_meta.antigravity.disabledTools` on `session/new` with `["read_file","search_web","schedule","swarm"]`:
  not honored. The model still reported all four and called `read_file` successfully. The binary does
  contain a `disabledTools,omitempty` JSON field, so the field exists but this path ignores it.
- Proposal: no additions to `AGY_DISABLED_TOOLS` now. The current default
  `["schedule","run_workflow"]` (OpenBot) is likely a no-op on 1.5.24: keep it (harmless) and note it in
  `docs/agy.md`. Candidates once a working switch exists: `schedule, run_workflow, swarm,
  define_subagent, manage_subagents, update_steps`.

## Non-goals
- grok and agy implementation (round 2 above is a proposal only).
- Anvil providers, Anvil role tool lists.
- Bot-side tools with no CLI twin (`write_todos`, `read_url`).

## Implementation plan
1. claude (`crates/bot/src/claude/run.rs` `ClaudeSettings`, `claude_args`): add `tools: Vec<String>`
   from `keys::CLAUDE_TOOLS`; non-empty adds `--tools <joined>` on both transports, before
   `CLAUDE_FLAGS`, next to `--disallowedTools`. Tests: argv contains the flag with the default;
   `[]` gives no flag; every default entry exists in the step-2 recording's `tools`.
2. Live check (one cheap turn, model haiku): record the SDK init with the default `--tools` plus the
   bot's MCP config into `tests/fixtures/claude_sdk/init_tools_trimmed.jsonl` (redacted); test that
   its `tools` holds exactly the allow-list plus `mcp__*` entries.
3. codex (`config.example.toml` default of `CODEX_DISABLED_FEATURES`, `codex.rs` fallback default if
   any): new default list; test that the thread `config` carries `features.<name> = false` for each.
   Check the names with `codex features list`.
4. Docs: `docs/claude.md#tool-trimming`, `docs/codex-cli.md` config keys, `docs/config.md`,
   `config.example.toml`, this doc's Deviations.

## Verification
- `cargo test -p bot --test all claude_sdk`, `... claude_run`, `... codex_`, `cargo xtask check-config`.

## Deviations
- T1 (TT1 live check 2026-12-05, CLI 2.1.334, `tests/fixtures/claude_sdk/init_tools_trimmed.jsonl`):
  `TodoWrite` and `WebFetch` named in `--tools` are absent from the init `tools`, so they stay out of
  the `CLAUDE_TOOLS` default (14 entries, not 16). Web fetch stays reachable through the `web-fetch`
  agent via `Task`. Re-add them in `config.toml` if a later CLI lists them.
- `--tools` with an unknown name: the CLI skips it silently (no error, exit 0).
- T4: no deviation; the five names come from `codex features list` (CLI 0.173.0).

## Risks
- A dropped claude built-in the owner misses: restore by editing `CLAUDE_TOOLS` in `config.toml`, no
  code change.
- `--tools` naming an unknown tool: silently skipped by CLI 2.1.334 (see Deviations), so a typo in
  `CLAUDE_TOOLS` drops that tool without a warning.
- codex `apps` off: ChatGPT connectors (Drive, GitHub app, ...) are unreachable from bot turns;
  restore through `CODEX_DISABLED_FEATURES`.
