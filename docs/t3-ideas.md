# t3-ideas — what T3 Code does, and what we might take

Owner request 2026-11-22 (this thread): a detailed comparison of harness/tools between the Anvil
backend (`crates/harness` + bot host tools, see [harness](harness.md)) and the repo `C:\1\t3code`
(T3 Code, pingdotgg, MIT — an open-source control plane that wraps provider CLIs: Claude Code,
Codex, Cursor, Grok, OpenCode, Antigravity, Kiro, Pi, Muse, fx, ACP). Facts below were read from
the t3code working copy that day (source paths cited); the repo may have moved since.

## Architecture difference (the root of every gap)

- Anvil has its own agent loop: `saengharness harness run --headless`, Rust, OpenAI-compatible
  endpoints, one session file, tools in `crates/harness/src/tools/`. Every tool is ours, testable
  in this repo, deterministic.
- T3 Code has NO agent loop of its own: `apps/server/src/orchestration-v2/Adapters/` wraps the
  provider CLIs/SDKs (e.g. `ClaudeAdapterV2.ts` uses the Claude Agent SDK), and injects its MCP
  server `t3-code` into those sessions. All file/terminal capability comes from the wrapped agent;
  T3 contributes control-plane MCP tools + orchestration (commands → orchestrator → event sink →
  effect worker; checkpoints per run).

## What T3 has that Anvil does not (source: `apps/server/src/mcp/toolkits/*`)

- ~90 MCP tools in 14 toolkits, but only 4 always loaded (`McpToolExposure.ts`
  `DIRECT_TOOLS`: `orchestrator_capabilities`, `delegate_task`, `task_status`, `tool_search`);
  the rest load deferred via `tool_search` (max 10 results/session, LRU cache 256 sessions,
  `list_changed` notification). Measured (runtime description strings + compact advertised
  schemas rebuilt per `advertisedJsonSchema.ts`): direct 4 = 3,830 chars ≈ 1,400 o200k tokens
  (delegate_task's schema 1,100–2,430, ±1,300 unverified against a serialized artifact);
  deferred descriptions ≈ 16,423 chars total. Anvil pays 15,161 chars ≈ 5,500 tokens/turn
  always. Per discovered tool: ≈70 tokens (exact-name hit) up to ≈730–1,460 tokens for one
  vague search that returns 10 long descriptions.
- Tool annotations on every tool: `Readonly`, `Destructive`, `Idempotent`, `OpenWorld`,
  hidden-from-outside / hidden-from-subagents / hidden-without-forge (e.g. `watch_pull_request`
  is `hidden-from-subagents`, `ci_logs` `hidden-without-forge`).
- `delegate_task` schema (contracts `orchestratorMcp.ts`): `task` ≤120,000, `target`
  {providerInstanceId?, driverKind?, model?, options?, environmentId?, projectId?}, `role`
  implementation|research|review|design|test|general, `isolation` shared|worktree, `mode`
  async|wait (timeoutMs ≤45s wait only), `runtimeMode` approval-required|auto-accept-edits|auto|
  full-access, `interactionMode` default|plan, clientRequestId ≤256 with paired-surrogate filter.
- Thread orchestration: `t3_thread_launch` (workspaceStrategy root|existing_worktree|worktree
  with baseRef/startFromOrigin/repositories ≤128; message ≤120,000; attachments ≤8; outputSchema
  needing a message), `t3_thread_send` modes auto|queue|steer|restart (caller's mode may not
  exceed the target's), `t3_thread_transfer` fork/merge_back/status with sourcePoint
  latest_stable|run|checkpoint, `t3_queue` (promote_to_steer), `t3_pending_request`
  (respond to user questions; cannot approve permissions), `t3_submit_output` (json ≤200,000
  against a requested outputSchema).
- PR/CI suite (`pullRequests` toolkit, all `hidden-without-forge`): create/update/respond/review
  (comments ≤50 with path/line/side)/merge (`expectedHeadSha` required; method
  merge|squash|rebase|fast-forward; auto or stack, not both), link/unlink lists, watch/unwatch
  (`until` checks|merged; wakes the thread on CI/comment/merge), `ci_logs` tail ≤2,000 (default
  200) / `ci_rerun`, `write_pull_request_guides` (review bot, 1–20 PRs) with
  `read_pull_request_guide` (Guide: stops[] with attention kind
  tradeoff|contract|product|risk|accessibility, excerpts, notes, questions; Run only
  Running|Failed — no Completed status, the result is read from the guide itself).
- Issues toolkit: Linear + generic (`IssueTargetInput` url OR key+projectId, struct-level
  not enforced — runtime error `IssueTargetIncompleteError`); `read_issue` returns
  `capabilities` flags and `writable`.
- Worktree: `t3_worktree_handoff` (branch req, baseRef default checked-out,
  startFromOrigin default server setting, runSetupScript default true, continuationPrompt
  ≤120,000; once per thread), `t3_worktree_status` takes NO parameters (an explicit empty
  struct serializes invalid anyOf — code comment), `t3_worktree_list` limit ≤
  `GIT_LIST_BRANCHES_MAX_LIMIT` = 200 (`packages/contracts/src/git.ts:16`).
- Scheduled tasks: cron OR webhook triggers (`schedule_task`, contracts `scheduledTask.ts`:
  interval ≥60,000 ms, fixed_time HH:MM + weekdays 0–6, once ISO-with-offset, webhook with
  signature header/encoding/prefix, maxDeliveryAgeMinutes 1–1440, dedupe
  coalesceWindowSeconds 10–3600, filters ≤16 on body/headers/query), `run_scheduled_task_now`.
- `request_secret`: opens a private user card per secret line (fields 1–8, name pattern
  `^[A-Za-z][A-Za-z0-9_]{0,31}$`, delivery secretRef|file, timeout 1,000–3,600,000 ms,
  default 10 min); the value never passes through the model.
- Preview/browser (dev-server-tab-bound), device (iOS/Android emulators), html_preview/render
  (≤512,000 chars), `send_to_user` (Markdown mid-turn, ≤ `SEND_TO_USER_MAX_LENGTH` = 4,000
  UTF-16 units, `packages/shared/src/toolOutput.ts:22`).
- Attachment bounds (contracts `chatAttachment.ts`): input 120,000 chars, ≤100 attachments,
  images ≤10 MiB each / 80 MiB total, files ≤50 MiB, image dataUrl ≤14M chars, id ≤128
  `^[a-z0-9_-]+$/i`; `McpAttachmentInput` = image minus `source` (recursive tree breaks model
  tool schemas) + file.
- Checkpoints: hidden git ref per run ordinal (`CheckpointStore.ts`), file rewind + conversation
  rollback coordinated by orchestration, not an MCP tool.
- Model-facing text: tool descriptions as behavior contracts ("after this call, end your turn"
  on watch_pull_request), `evals/` suites (mcp-tool-use, thread-titles, pr-content — evals import
  prompts from source, never copies), `GitManager.ts:987-1003` folds repo AGENTS.md/CLAUDE.md +
  recent commit subjects into commit/PR-text generation (eval `pr-content` proves project
  instructions cannot redirect it).

## What Anvil has that T3 does not (no action needed)

Own file tools (read_files with windows/images/OCR, str_replace with shape repair + aliases,
glob), own code_search/web_search (surf chain + SSRF-guarded read_url with DNS pinning), own
terminal + background tasks, worktree guard enforced in code (two layers, W1–W5 in TODO),
curated memory + repo-memory tools + read gate, skill tool, craft/rust-anything host tools,
computer-use, Roblox, deterministic compaction (no LLM cost) + image trim + rollover, marker
feedback loops (gate/preference/goal/send_file/followups corrected on the next turn, S11.162-164).

## Backlog — the 5 proposals (owner-approved direction, 2026-11-22)

Ordered as in the thread. 1–3 were built the same day on branch `2026-11-22-163859` (smokes
S11.211–S11.214); 4 was cancelled by the owner the same day before any code landed (the
implementation agent was killed at session end with zero commits, branch and worktree deleted);
2026-11-23 (owner option C): 1 and 2 removed, only 3 stays in the code; 5 cancelled the same day.

1. **Worktree handoff card (bot-side)** — from `t3_worktree_handoff`: `!worktree handoff
   <branch>` moved a bound thread's repo into `../saengharness-wt/<branch>`. REMOVED by the owner
   2026-11-23 (option C, keep only 3): agents already make their own worktree per the repo
   rules, and the moved session still resumed with the old path in its history.
2. **Tool annotations** — from `Tool.*`: readonly/destructive/idempotent on the harness `Tool`
   trait, a ⚠️ badge on the progress card and the `!tool` panel, a map in the rule-hook context.
   REMOVED by the owner 2026-11-23 (option C, keep only 3): display-only, nothing blocked a
   tool, and no rule read the map.
3. **`SAENGHARNESS_OUTPUT`** — from `t3_submit_output` + outputSchema: a per-thread schema, the
   turn's final answer must hold `SAENGHARNESS_OUTPUT {"data": {...}}` valid against it, mismatch
   feeds back next turn, validated JSON feeds goal acceptance (built; see
   [output-schema](output-schema.md)).
4. **PR watch through the existing scheduler** — from `watch_pull_request`: a scheduled-task
   trigger that checks a PR with `gh` and wakes the thread on failed checks/conflicts. NOT the
   18-tool PR suite (Discord + `gh` over the terminal already cover it). CANCELLED by the owner
   2026-11-22 — never started (the implementation agent was killed at session end with zero
   commits); the idea stays on record here, no work planned.
5. **Checkpoint rollback** — tiny version: before each file-editing turn the bot saves a
   `git stash create`-style ref; `!undo` rolls the repo back one turn. CANCELLED by the owner
   2026-11-23 before any code: git already gives the rollback (agents commit after every
   verified change), so the bot-side snapshot adds nothing.

## Deliberately not taken (and why)

- `tool_search` deferred loading: solves a ~90-tool problem; Anvil has 14 base tools + env-gated
  host tools. At that size the fixed set is cheaper in every multi-tool turn (numbers above).
- The full PR/issue/thread-orchestration/preview/device/html toolkits: bound to T3's server
  architecture; Anvil's Discord threads + terminal already cover the need.
- `request_secret`: Anvil's `!key` modal (`bot/src/key_entry.rs`) is the same pattern already.
- Marker feedback / evals of model-facing text: Anvil has both (marker feedback smokes S11.162-164;
  [prompt-eval](prompt-eval.md)).
- `expectedHeadSha` merge guard: a prompt rule in `backend_rules.md` covers the same risk
  without a tool.
