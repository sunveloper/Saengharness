# Backend interop: share Anvil's features with claude, agy, codex, grok (study)

Status: study 2026-12-06, no code. Source: scout survey S1 (read-only, docs + code, nothing run).

## Already shared (all 5 backends)
- Prompt blocks built in `jobs.rs` `run_job` (~L1815-1905): memory suffix, goal/gate/preference
  markers, suite-gate line, multi-item block, keeper line.
- `<send_file>` line (`send_file::prompt_with_line`; Anvil has it in its own prompt).
- Session prefix (`agy_turn.rs`, `codex_turn.rs`, `grok_turn.rs`, `harness_turn.rs`, `claude_env.rs`).
- Post-turn checks: sloppy scan, verify gate, git-guard (`post_turn.rs`, `git_guard.rs`).

## Anvil only (inside the harness tool loop)
- Orchestrator mode, role prompts, role sub-agents (scout/coder/reviewer/writer/browser), brief/report
  schema + attestation, worktree guard, notebook, `merge_branch`/`merge_main`,
  `set_sub_agent_models`, role policy guard (file classes, shell guard, strikes).
- Tool-output compaction, `read_url`/`web_search`/browser/craft/computer tools, tool approval cards.
- Partial elsewhere: claude has rule hook + read gate (`--settings` hooks, `hooks.rs:45,58`),
  `repo-memory` MCP (`mcp_memory.rs`), native `Task`, disk skills. codex has `multi_agent`,
  `skill_search`, `approvalPolicy`. agy-fast `apply_edits`/`run_checks` bypass rule hook (`docs/agy.md`).

## Extension points
- claude: `--mcp-config` + `--strict-mcp-config` (`hooks.rs` `mcp_config_args_with`).
- agy: ACP `mcpServers` on `session/new|resume|load` (`agy/acp.rs`, used by agy-fast).
- codex: `-c mcp_servers...` via `CODEX_CONFIG_OVERRIDES` (unproven in repo).
- grok: unverified; no `mcpServers` use in `grok_turn.rs`.
- Reusable: `mcp_memory.rs` (stdio MCP server), `mcp_client.rs`, `mcp_subagent.rs` (retired gemini sub-agent).

## Options, ranked
1. S: move Anvil's `# Working with the user` text (`harness` `prompt.rs`) to a shared constant;
   `jobs.rs` appends it for the 4 CLI backends.
2. S-M: mount `repo-memory` MCP in agy (same path as agy-fast), codex, grok.
3. Spike: prove codex and grok accept a bot MCP server.
4. L: bot-hosted "team" MCP server (`agent`, `send_message`, `notebook`, `merge_branch`) backed by
   harness child spawn + `worktree.rs`; mount in every CLI backend. Gives all backends role sub-agents
   and the worktree guard.
5. L: cross-backend delegation: option 4's `agent` with a `backend` arg; child runs
   `Backends::run_on` (real CLI, its own login and quota).
6. M: rule hook + shell guard for codex/grok through their approval seams.
7. L, low value: compaction for CLI backends (their built-in tools bypass it).

## Terms risk found (existing code — superseded 2026-12-09)
- `docs/cc-api.md`: `bot::cc_api` spends a Claude account's OAuth token outside the Claude Code CLI,
  imitating its identity. Anvil profiles `cc`, `cc_haiku`, `cc_sonnet` use it.
- `docs/chatgpt.md`: sends `tokens.access_token` + `chatgpt-account-id` (ChatGPT login) directly.
- Originally flagged on 2026-12-06 under the broader AGENTS.md "Backend terms" rule. Superseded
  2026-12-09: AGENTS.md terms rule is narrowed to Gemini/Antigravity (`agy`) only, so Claude,
  ChatGPT, and Grok paths are no longer restricted by it.

## Outcome (2026-12-06)
- The owner approved a follow-up design, backend-team: a shared prompt block, repo-memory MCP for
  agy/codex/grok, CLI sub-agents via `agent-run`, and a team MCP server.
- W1-W3 were built on an integration branch. The owner then cancelled the work before W4 and
  ordered every commit dropped. Nothing reached `main`, and the design doc went with the branch.
- Kept knowledge: spike S3. codex mounts a per-turn MCP server with
  `-c mcp_servers.<n>.command/args` plus `default_tools_approval_mode="approve"`; without that,
  exec mode cancels the call. grok accepts ACP `mcpServers` on `session/new`: stdio, lazy load,
  and it needs a permission answer. The spikes.md entry was dropped with the branch, so re-run it
  before relying on it.
- Kept code: the grok_acp test fix (count only `Progress::Tool`), redone on `main`.
