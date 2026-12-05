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
  `["view_image","image_generation","browser_use","computer_use","apps","skill_search","sleep_tool","memories","hooks"]`;
  every name must exist in `codex features list` (CLI 0.173.0); a name the CLI lacks is dropped
  from the default with a note here. `shell_tool` and `unified_exec` never listed (they carry the
  shell).

## Non-goals
- grok (`--tools` on `agent stdio` unverified) and agy (`disabledTools` names unknown).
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

## Risks
- A dropped claude built-in the owner misses: restore by editing `CLAUDE_TOOLS` in `config.toml`, no
  code change.
- `--tools` naming an unknown tool: CLI behaviour unknown (error or silent skip); step 2 checks it.
- codex `memories` / `hooks` off: the owner's own `~/.codex` hooks and memories stop applying to bot
  turns.
