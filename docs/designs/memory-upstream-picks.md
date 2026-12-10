# Upstream claude-mem picks for native repo memory (token-free)

Status: proposed (2026-12-10). Owner order: port all 7 picks of the first survey, plus the extra
token-free picks of the second survey, from upstream
[thedotmack/claude-mem](../third-party-notices.md#thedotmackclaude-mem) at `19472b6a` (local clone
`F:\1\_TypeScript\claude-mem`, paths below are under its `src/` unless marked). Single features
only, no parity (AGENTS.md "Repo memory stays native").

## Goals
- Less noise and fewer duplicates in the native store; better-ranked rows in injected context and
  read-gate notes; a doctor view of memory health.
- Zero extra LLM tokens: no new LLM call, no bigger per-turn prompt except where stated (P6:
  ~10 input tokens per session).
- Owner rule (2026-12-10): a drawback counts only when it spends more LLM tokens; code size,
  columns, migrations and config keys are not drawbacks.

## Non-Goals
- Anything on the rejected list in
  [third-party notices](../third-party-notices.md#thedotmackclaude-mem) (vector search, LLM
  condense or adjudication, MCP write tools, Claude-only hooks, viewer, cloud).
- Rewriting old rows (dedup and reinforcement apply to rows written after the migration; old rows
  get a backfilled key only, see P3).

## Picks

### P1 Tool skip list (re-wire `[memory] skip_tools`)
- Upstream: `shared/is-tool-skipped.ts` (case-insensitive set; an `mcp__`-qualified native name
  keeps its server scope).
- Native today: `[memory] skip_tools` (`keys::MEMORY_SKIP_TOOLS`, 5 defaults in
  `config.example.toml`) is still shipped but has had no reader since the observer chain was
  deleted (2026-12-10 W3; it was `observer/chain.rs:104`). Only `tests/smoke_defaults.rs` reads it.
- Change: `memory::obs::is_tool_skipped(name, &skip)`; `Feed::after_turn` drops skipped calls
  before `record_turn` (no `tool_uses` row, not in the raw record `Tools:` line, no paths from
  them). `Feed::open` reads the list once.
- Token effect: saves (shorter raw records and recall hits).

### P2 Memory-retrieval tools never recorded
- Upstream: `shared/memory-retrieval-tools.ts:18` (`isRecursiveMemoryTool`).
- Change: a fixed list in `obs.rs` (`mem_search`, `outline`, `unfold`, with or without an MCP
  server prefix such as `repo-memory__`), applied with P1; not configurable.
- Token effect: saves (memory stops recording its own lookups).

### P3 Bash command skip patterns
- Upstream: `shared/shell-command-skip.ts:90` (`isShellCommandSkipped`, regex on the command).
- Change: `[memory] skip_bash_patterns` (string array of regexes, default
  `["^\\s*(ls|cd|pwd|cat|git status|git diff --stat)\\b"]`; invalid regex = WARN once, ignored);
  applied to shell tool calls (`run_terminal_command`, `Bash`; command from input key `command`)
  with P1.
- Token effect: saves.

### P4 Private-only prompt skips the turn
- Upstream: `services/worker/validation/PrivacyCheckValidator.ts:21`
  (`checkUserPromptPrivacy`), `shared/deliverables-transcript.ts:82`.
- Native today: `record_turn` strips `<private>` from the prompt but still stores a raw record
  built from the answer and tool calls.
- Change: prompt empty after `store::privacy::strip_tags` (and non-empty before) =
  `marker=skipped reason=private`, nothing stored (no prompt, observation, summary or
  `tool_uses` row).
- Token effect: neutral.

### P5 Excluded projects
- Upstream: `utils/project-filter.ts:76` (`isProjectExcluded`, used at session init and capture).
- Change: `[memory] exclude_projects` (string array of globs on the repo key and repo path,
  default `[]`). A match: `record_turn` not called, `inject::with_session_memory` /
  `turn_memory` / recall / read-gate notes return empty for that repo; INFO
  `op=memory.exclude project=` once per session.
- Token effect: saves (nothing injected for that repo).

### P6 Security observation types
- Upstream: `plugin/modes/code.json` (`security_alert`, `security_note`).
- Change: `obs.rs` type list and `MARKER_FORMAT` gain both; `inject.rs` `TYPES` gains them with
  an icon each so they render in context. Concepts and multi-mode files stay out.
- Token effect: costs ~10 input tokens per session (two words in the cached `MARKER_FORMAT`).

### P7 Search recency window for per-prompt recall
- Upstream: `shared/search-settings.ts:7` (90 days), applied in
  `worker/search/SearchOrchestrator.ts:84-88`.
- Change: `[memory] recall_recency_days` (default 90, 0 = off) sets `Filters.date_start` in
  `inject::recall_block` only. `mem_search` stays unbounded (the model asks for old work there on
  purpose).
- Token effect: saves (fewer stale recall lines).

### P8 Cross-session tier-0 dedup by normalized title
- Upstream: `services/sqlite/dedup-store.ts:54` (`title_norm_key`), `:68`
  (`findTier0Canonical`), `dedup/normalize.ts:14`.
- Native today: `content_hash = sha256(session, title, narrative)` (`store.rs:528`), unique per
  `(memory_session_id, content_hash)`: the same lesson from two channels or two sessions is two
  rows.
- Change: migration step adds `observations.title_key TEXT` (NULL allowed),
  `occurrence_count INTEGER NOT NULL DEFAULT 1`, index `(project, title_key)`; backfill
  `title_key` for old rows in the same step via a Rust-side pass at `Feed::open` (SQL cannot run
  the normalizer), stamped in `memory_meta` so it runs once.
  - Normalizer: NFKC, lowercase, keep `\p{L}\p{N}` runs joined by one space, trim; Thai letters
    kept as is; empty result = NULL key (never merges).
  - Key = sha256(project, normalized title), first 16 hex.
  - `record_turn` with `Obs::Valid`: an existing row with the same key in the project = no new
    observation; `occurrence_count += 1`, `facts`/`files_*` union (caps kept), P9 reinforcement
    recorded; INFO `op=memory.obs marker=valid dedup=merged obs_id=`. The summary row is still
    written (it is per session). Raw records never merge (their titles are prompts).
- Token effect: saves (fewer duplicate rows in injected context).

### P9 ACT-R reinforcement ranking of injected context
- Upstream: `services/reinforcement/strength.ts:17` (`ACT_R_DECAY` 0.5), `:23`
  (`MAX_REINFORCEMENT_HISTORY` 10), `rank.ts:15` (score), `rank.ts:77` (recency head),
  `persist.ts`.
- Change: column `observations.reinforced_at TEXT NOT NULL DEFAULT '[]'` (JSON epochs, newest 10)
  in the P8 step. P8 merge appends now. `inject::context_rows` reads a pool of
  5 x `CONTEXT_OBSERVATIONS` newest rows, scores
  `ln(1 + age^-d + 1.0 * sum(reinforce_age^-d))` (ages in days, floor 1 h), keeps the 3 newest
  rows as a recency head, fills the rest by score, then renders in the current date order.
- Token effect: neutral (same row count, better rows).

### P10 Specificity-ranked read-gate notes
- Upstream: `cli/handlers/file-context.ts:89` (`deduplicateObservations`: one per session, +2 if
  the file is in `files_modified`, +2 when <= 3 files, +1 when <= 8; fetch 40, show 15).
- Native today: `lookup::observations_by_file` (`lookup.rs:51`) is newest-first with a plain
  `LIMIT`; the read gate shows 3.
- Change: fetch 40, score as upstream, one per `memory_session_id`, ties newest first, cut to the
  caller's limit.
- Token effect: neutral.

### P11 Context budget fit by binary search
- Upstream: `services/context/ContextBudget.ts:56-128`.
- Native today: `inject::render_context` halves `n_sessions`, then `n_obs`, until the text is
  <= `CONTEXT_OUTPUT_LIMIT` (`inject.rs:396-408`): one char over can drop half the rows.
- Change: keep the order (sessions first, then observations) but binary-search the largest count
  that fits at each stage.
- Token effect: neutral to slightly more context kept inside the same 10,000-char cap.

### P12 FTS merge and `tool_uses` retention
- Upstream: `services/infrastructure/FtsMaintenance.ts:60` (bounded FTS5 `merge`),
  `services/sqlite/tool-uses.ts:576` (`purgeLinkedToolUses`).
- Change: the `memory_feed::loops` maintenance tick runs `INSERT INTO <fts>(<fts>) VALUES('merge', 200)`
  on each memory FTS table, bounded; `[memory] tool_uses_keep_days` (default 30, 0 = keep) deletes
  older `tool_uses` rows. INFO `op=memory.maint fts_merged= tool_uses_deleted=`.
- Token effect: neutral.

### P13 Memory doctor
- Upstream: `worker-service.ts` `doctor` / `status` commands.
- Change: `!memory doctor` (bot reply, owner-facing, `t!` text) via one resolver
  `memory::doctor::report(conn, project)`: row counts (observations, summaries, prompts,
  tool_uses), FTS integrity (`INSERT INTO <fts>(<fts>) VALUES('integrity-check')`), segmenter
  version stamp, orphan `obs_files`/`tool_uses`, merged-duplicate count (P8), and the marker
  outcome rate per backend/model from a new `obs_outcomes` counter table (written by
  `record_turn`, one row per day x backend x model x outcome).
- Token effect: neutral (owner command, no LLM).

## Implementation plan
Each step is one coder item; tests in the named files (`--test all <filter>`).
1. W1 capture filters (P1, P2, P3, P4, P5 capture side): `crates/memory/src/obs.rs`,
   `crates/bot/src/memory_feed.rs`, `config.example.toml` (`skip_bash_patterns`,
   `exclude_projects`); tests `crates/memory/tests/obs.rs`, `crates/bot/tests/memory_feed.rs`.
2. W2 types + recency + budget (P6, P7, P11): `obs.rs`, `inject.rs`, `config.example.toml`
   (`recall_recency_days`); tests `crates/memory/tests/{obs,inject}.rs`.
3. W3 exclude on inject side (P5): `inject.rs`, `crates/bot/src/memory_inject.rs`,
   `crates/bot/src/read_gate.rs`; tests `crates/memory/tests/inject.rs`, bot read-gate tests.
4. W4 dedup + reinforcement (P8, P9): `store.rs` migration, `crates/memory/src/dedup.rs` (new:
   normalizer, key, backfill), `obs.rs`, `inject.rs`; tests `crates/memory/tests/{dedup,obs,inject,migrations}.rs`.
5. W5 read-gate ranking (P10): `lookup.rs`; tests `crates/memory/tests/lookup.rs`.
6. W6 maintenance (P12): `memory_feed.rs` loops, `config.example.toml` (`tool_uses_keep_days`);
   tests `crates/bot/tests/memory_feed.rs`.
7. W7 doctor (P13): `crates/memory/src/doctor.rs` (new), `obs_outcomes` migration,
   `crates/bot/src/memory_ui.rs`; tests `crates/memory/tests/doctor.rs`, bot memory_ui tests.
Each step updates `docs/memory-feed.md` / `memory-inject.md` / `memory-store.md` /
`memory-api.md` / `config.md` as it touches them, and the `Reviewed up to` / `Ported` lines in
`docs/third-party-notices.md`.

## Risks
- P8 merges two different lessons that share a title ("Fix build"): only marker titles merge, and
  the normalizer keeps every word; the INFO `dedup=merged` line and the doctor count show the rate.
- P8 backfill on a big DB: one Rust pass at boot, batched, stamped once.
- P5 glob on a Windows path: match both the repo key and the normalized forward-slash path.
- P3 default patterns hide a command the owner wants: `skip_bash_patterns = []` turns it off.

## Verification
- `cargo test -p memory --test all obs`
- `cargo test -p memory --test all inject`
- `cargo test -p memory --test all dedup`
- `cargo test -p memory --test all lookup`
- `cargo test -p memory --test all migrations`
- `cargo test -p memory --test all doctor`
- `cargo test -p bot --test all memory_feed`
- `cargo xtask check-config`
- `cargo xtask test --all` once at the end (milestone rule).
