# claude-mem via MCP (replace native repo memory)

Status: **rejected** (owner, 2026-12-10). Native memory stays; upstream is a reference to pick features from, pinned in [third-party notices](../third-party-notices.md#thedotmackclaude-mem). Why: step 0 (below, [spikes](../spikes.md)) showed a ~800 MB Bun worker, default settings that spend Claude calls, `/api/context/inject` blind to saved records, and no column mapping on save.  Earlier: proposed, revision 3 (2026-12-09).
marker written by the working model, raw record as fallback; docs only for now, no code yet. Owner request: swap the native claude-mem-style memory
for upstream [thedotmack/claude-mem](https://github.com/thedotmack/claude-mem) reached over MCP,
every backend where possible, Anvil first. Owner revision (2026-12-09): no LLM, zero token spend;
MCP is the primary memory path; native memory is dropped (no switch, no fallback) and marked
outdated; old data need not survive a rebuild + install.
Facts come from two read-only surveys (repo map; upstream v17.3.1 docs + source). Items marked
*unverified* are closed by step 0.

## Goals
- Upstream claude-mem worker owns storage, search and the recent-context index; agents reach it
  through its MCP server (`search`, `timeline`, `get_observations`, `save_memory`).
- No extra LLM call for memory: no bot observer, no upstream observer, no separate summary session.
  The working model writes a short summary marker in the same turn (cached context, about 80-150
  output tokens); without it capture falls back to a deterministic raw record.
- Every backend gets the context index in its prompt; MCP tools on Anvil first, then claude, agy,
  grok, codex.
- Native claude-mem-equivalent code removed in this work; its docs marked outdated, then deleted.

## Non-Goals
- Curated memory, preferences, goals, continuity/carry-over, experience rows, `job <id>` recall:
  Saengharness-specific, stay (`curated.rs`, `continuity.rs`, `experience*`, `job_memory.rs`).
- `outline` / `unfold` (codegraph folds) stay on the native `repo-memory` MCP server, which keeps
  only those two tools.
- Migration of old observations: fresh start (owner: old data may not survive rebuild + install).
- Fork or vendoring of claude-mem; upstream server runtime (`CLAUDE_MEM_RUNTIME=server`); hosted
  observer.

## Same-turn summary marker (revision 3)
- Why not a separate summary session with the working model: it re-sends the turn record as fresh
  uncached input (about 2-6k tokens per turn) on the most expensive model, plus thinking tokens;
  dearer than upstream's haiku observer. Rejected (owner, 2026-12-09).
- Instead the run prompt (English, every backend, one sentence in the standing rules block that
  already carries `SAENGHARNESS_MEMORY`) asks the model to end a turn that did real work with one
  line: `SAENGHARNESS_OBS {"title": "<= 80 chars", "type": "bugfix|feature|refactor|change|discovery|decision", "summary": "<= 400 chars", "facts": ["<= 5 short facts"], "files": ["paths"]}`.
  Skipped on a turn that only chats or reads.
- Parser: next to `crates/memory/src/curated/marker.rs` (same strip-and-parse pattern as
  `SAENGHARNESS_MEMORY`); the line is stripped from the Discord post and from the stored final
  answer.
- Capture: marker present and valid: `title`/`summary`/`facts`/`files`/`type` go into the
  `/api/memory/save` record (`metadata.obs_type`, `metadata.files`), plus the raw tool/file list from
  the trace. Missing or invalid: raw record below; INFO `op=claude_mem.obs marker=missing|invalid
  reason=`.
- Cost: instruction about 100 input tokens (cached prefix) + 80-150 output tokens per working turn.

## Raw record (fallback, token-free)
- Upstream's normal path (`POST /api/sessions/observations`, `/api/sessions/summarize`) queues each
  event for its observer LLM (default `claude` + `haiku`). We never call those endpoints.
- `POST /api/memory/save {text, title, project, metadata, cwd}` (`MemoryRoutes.ts`) writes an
  observation straight to the DB via `saveMemory` and returns its id: no LLM (*unverified* that no
  background enrichment follows; step 0 checks the worker log and `/api/processing-status`).
- Without a valid marker the bot builds the record from data it already has, no model call:
  - `title`: first line of the owner prompt, 80 chars.
  - `text`: owner prompt (trimmed), tools used with counts, files read/written (from the job trace),
    final assistant answer (trimmed to `keys::MEMORY_TURN_TEXT_CHARS`, default 1500), outcome
    (done/error/cancelled).
  - Thai: append an ICU word-segmented copy of the Thai text (space-separated words) so upstream
    FTS5 unicode61 indexes Thai words. Reuses the segmenter from native `search.rs` (moved to
    `crates/memory/src/segment.rs`, the one piece of native search kept).
  - `metadata`: `{thread, job, backend, model, platformSource: "saengharness"}`;
    `project` = continuity repo identity (`github.com/<owner>/<repo>`), never `basename(cwd)`.
- `<private>` stripping stays bot-side (`store/privacy.rs::strip_tags` moved with the segmenter).
- Worker settings the bot documents and checks at startup: `CLAUDE_MEM_ONLINE_OPTIN=false`,
  telemetry disabled; observer provider irrelevant because nothing is queued for it.
- Cost of the choice: observations are raw turn records, not LLM-compressed narratives; no
  per-tool-call observations; no session summaries. Search quality depends on FTS5 (+ optional
  Chroma local embeddings, also token-free).

## Current state (native, to be removed)
- Crate `memory` + bot glue, about 11.4k LOC. Removed parts: `store.rs`, `search.rs` (except the
  segmenter), `mem_search.rs`, `lookup.rs`, `observer/*`, `queue.rs`, `inject.rs::context_block` /
  `render_context`, bot `memory_api.rs` (mem-search route), `mcp_memory.rs` `mem_search` tool,
  observer wiring in `lifecycle/wiring.rs:285,900-916`, `[memory]` observer keys
  (`llm_timeout_ms`, `observer_max_output_tokens`).
- Kept: `memory_feed.rs` (rewired), `memory_inject.rs` (rewired), curated/continuity/experience,
  `mcp_memory.rs` with `outline`/`unfold`.
- Read gate (`read_gate.rs`, `/api/memory/observations/by-file`) loses its data source: dropped;
  `[memory] read_gate` removed (default was already `false`).

## Design

### Client
- `crates/memory/src/claude_mem.rs`: `ClaudeMemClient` (reqwest, `keys::MEMORY_CLAUDE_MEM_URL`,
  default `http://127.0.0.1:37777`, step 0 confirms the Windows port rule). Methods `health`,
  `save`, `context_inject`. Each failure logs
  `op=claude_mem.<call> project= thread= job= status= err=` at ERROR and returns; memory never
  blocks or fails a turn. INFO per save: `op=claude_mem.save id= project= chars=`.

### Worker lifecycle
- Bot does not install claude-mem. `cargo xtask install` checks `claude-mem` + Bun on PATH and
  prints the pinned install command when missing; never runs it.
- Startup: `GET /api/health`; down: run `keys::MEMORY_CLAUDE_MEM_START_CMD` (default
  `claude-mem start`) once, recheck after 10 s; still down: ERROR log + one owner card; turns run
  with no memory capture or index.
- Pinned upstream version in `config.example.toml` comment and `docs/claude-mem.md`. Contract test
  replays recorded worker responses (`tests/fixtures/claude_mem/*.json`).

### Capture
- `Feed::after_turn` keeps the trace scan; replaces `observe`/`summarize` queue rows with one
  `ClaudeMemClient::save` per turn (built as above). Session-end rows dropped (nothing to close).
- `skip_tools` stays as the filter of the tool list in the record.

### Injection
- `MemoryInject::session_prefix`: `context_block` replaced by
  `GET /api/context/inject?project=<repo identity>`, wrapped in `<claude-mem-context>` (upstream
  tag that stops recursive capture), same `inject_max_chars` cap. Curated memory, carry-over,
  preferences unchanged.

### Tools per backend
- One `McpServerSpec {name: "claude-mem", command, args, cwd, env}` from
  `keys::MEMORY_CLAUDE_MEM_MCP_CMD` (default `node <plugin>/scripts/mcp-server.cjs`, path resolved
  at startup); allow-list `keys::MEMORY_CLAUDE_MEM_TOOLS` (default `search,timeline,
  get_observations,save_memory`). Each backend adapter renders the spec.
- Anvil (step 2): spawn via existing stdio `mcp_client.rs`; host tools `claude-mem__<tool>`;
  `repo-memory__mem_search` gone. Tool descriptions tell the model to pass `project` = repo
  identity (the bridge also injects it when missing).
- claude (step 3): `servers.insert` in `mcp_config_args_with` (hooks.rs), `--allowedTools
  mcp__claude-mem__*`. Owner-installed claude-mem plugin inside the spawned `claude` would capture
  through hooks and spend tokens on its observer: detected at startup, WARN
  `op=claude_mem.plugin_detected`, documented; bot spawns `claude` with `--strict-mcp-config` and
  does not disable the owner's plugin.
- agy (step 4): fill ACP `session/new`/`session/load` `mcpServers` (field exists, acp.rs:740).
  MCP through ACP is the CLI's supported interface; owner confirms it is within the Antigravity
  terms before merge (AGENTS.md Gemini rule).
- grok (step 4): fill its ACP `mcpServers` the same way.
- codex (step 4, spike first): app-server `-c mcp_servers.claude-mem.*` override; unsupported:
  codex keeps the injected index only, documented.

## Problems and proposed fixes
1. Thai recall without ICU in upstream: segmented Thai copy in each record (above); step 0 runs a
   20-query Thai/English recall set; target hit@5 >= 0.8. Below target: enable Chroma (local
   embeddings, no tokens) and rerun; still below: owner gate.
2. Project collision (`basename(cwd)`): bot always sends `project` = repo identity; MCP server
   cwd = main checkout.
3. Upstream observer spends tokens if anything queues to it: bot never calls `/api/sessions/*`;
   step 0 confirms `save` queues nothing.
4. Runtime dependencies (Node, Bun, optional uv) and a second process: install check, startup
   health probe, owner card when down.
5. Old data: fresh start; native tables left in the old DB file untouched, never read.
6. Read gate loses its source: dropped (was off by default).
7. Upstream churn (v17, docs lag): pinned version + fixture contract tests.
8. Telemetry / hosted observer: documented as off; startup logs effective values.

## Step 0 results and revision 4 (2026-12-10, proposed)
Evidence: [spikes](../spikes.md#claude-mem-1732-worker-token-free-save-2026-12-10-design-claude-mem-mcp-step-0). Changes to the design above:
- R4.1 Thai: upstream FTS already finds Thai words and substrings (20/20 hit@5, no segmentation). Drop the segmented copy and `segment.rs`; all of native `search.rs` goes in step 5.
- R4.2 Injection: `/api/context/inject` ignores `manual-*` sessions (always `No previous sessions found.` for our saves). The bot renders the index itself from `GET /api/observations?project=<identity>&limit=<n>` (id, time, type, title; upstream legend shape), wrapped in `<claude-mem-context>`, same `inject_max_chars` cap.
- R4.3 Worker settings: a fresh data dir defaults to observer on, work-view auto refresh, tier routing, auto update, Chroma, telemetry, cloud sync ws; the first boot spent a Claude call (`Agent run (scheduled)` with the owner's OAuth token). Env vars do not override `settings.json`. The bot owns its data dir (`keys::MEMORY_CLAUDE_MEM_DATA_DIR`, default `<data>/claude-mem`), writes the off-list from the spike into `settings.json` before every start (rewrites drift, INFO `op=claude_mem.settings fixed=<keys>`), port from `keys::MEMORY_CLAUDE_MEM_URL`.
- R4.4 Start: `claude-mem start` needs `claude-mem install`, which wires hooks into Claude Code. Never run it. The bot starts `bun <plugin>/scripts/worker-service.cjs` with `CLAUDE_MEM_DATA_DIR`, and the MCP server as `node <plugin>/scripts/mcp-server.cjs` with the same env. `<plugin>` = `<npm root -g>/claude-mem/plugin`, resolved at startup.
- R4.5 Install (owner 2026-12-10: the installer installs every dependency): `cargo xtask install` runs `npm i -g --allow-scripts=bun bun@<pin> claude-mem@<pin>` and `bun install --production` in `<plugin>` when the version differs; follows the latest-release policy for vendored tools with the pin as fallback ([vendored tools](../craft.md#vendored-tools)).
- R4.6 Record shape: `/api/memory/save` is `.strict()` (`text, title, project, metadata, cwd` only) and maps nothing from `metadata` to columns (`type` is always `discovery`). Marker `type`, `facts`, `files` go into `text` as labelled lines plus `metadata`; body sent as UTF-8 JSON.
- R4.7 Tool allow-list default: `search,timeline,get_observations,save_memory` stays (19 tools upstream; corpus/review/smart_* tools are not exposed).

## Implementation plan
0. Spike (no tracked code): install pinned claude-mem on Windows; record `health`, `memory/save`,
   `context/inject`, MCP `tools/list` + `search` into `tests/fixtures/claude_mem/` (redacted);
   confirm `save` triggers no LLM; Thai recall set; results in `docs/spikes.md`. Gate if any check
   fails.
1. Client + keys + marker: `claude_mem.rs`, `segment.rs` (moved), `obs_marker.rs` (parser +
   strip), the marker sentence in the run-prompt rules block, `MEMORY_CLAUDE_MEM_*`,
   `MEMORY_TURN_TEXT_CHARS` in `config.example.toml`; tests `crates/memory/tests/claude_mem.rs`
   (local axum stub fed by fixtures: request shape, Thai segment copy, error path logs and returns)
   and `crates/memory/tests/obs_marker.rs` (valid, missing, invalid JSON, oversize fields, stripped
   from the posted text).
2. Anvil + shared capture/injection: `memory_feed.rs`, `memory_inject.rs`, `harness_builtins.rs`,
   `mcp_memory.rs` (drop `mem_search`); tests `crates/bot/tests/memory_feed.rs`,
   `memory_inject.rs`, `mcp_memory.rs`, `crates/harness/tests/host_tools.rs`; UI-state test:
   `!memory` status and the Anvil tool list agree.
3. claude: `hooks.rs` server entry + plugin detection; test of generated `mcp_subagent.json`.
4. agy, grok, codex: `mcpServers` from the spec; tests `agy_acp.rs`, `grok_acp.rs`; codex per spike.
5. Remove native: files listed under Current state, their tests, observer wiring, keys; docs
   `memory-store.md`, `observer.md`, `memory-api.md` (mem-search/read gate parts) deleted, README
   row updated, new `docs/claude-mem.md`.

Until step 5 lands, the native docs carry an "Outdated" banner pointing here.

## Verification
- `cargo test -p memory --test claude_mem`
- `cargo test -p bot --test memory_feed --test memory_inject --test mcp_memory --test agy_acp --test grok_acp`
- `cargo test -p harness --test host_tools`
- `cargo xtask test --all` once at the end (milestone rule).
- Manual (owner): Anvil thread; a turn runs; worker viewer shows one observation per turn with
  `platformSource=saengharness` and the marker's title/summary; the marker line is not in the
  Discord post; worker log shows no LLM call; next fresh thread gets the index;
  `claude-mem__search` finds a Thai word from that turn.
