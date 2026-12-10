# Upstream claude-mem picks for native repo memory (token-free)

Status: done (2026-12-10: P1-P31 shipped, drift review pass, `cargo xtask test --all` 6682 passed / 0 failed on
2a14d67; see Outcome). Approved (owner, 2026-12-10, base 0fc072d; third survey pass CMS4-CMS10 added P14-P31 and
amended P3, P8, P9, P12, P13; P27 shipped first in 0fc072d). Owner order: port all 7 picks of the first survey, plus the
extra token-free picks of the later surveys, from upstream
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
- Status: done 2026-12-10 (W1).

### P2 Memory-retrieval tools never recorded
- Upstream: `shared/memory-retrieval-tools.ts:18` (`isRecursiveMemoryTool`).
- Change: a fixed list in `obs.rs` (`mem_search`, `outline`, `unfold`, with or without an MCP
  server prefix such as `repo-memory__`), applied with P1; not configurable.
- Token effect: saves (memory stops recording its own lookups).
- Status: done 2026-12-10 (W1).

### P3 Bash command skip patterns
- Upstream: `shared/shell-command-skip.ts:90` (`isShellCommandSkipped`, regex on the command).
- Change: `[memory] skip_bash_patterns` (string array of regexes, default
  `["^\\s*(ls|cd|pwd|cat|git status|git diff --stat)\\b"]`; invalid regex = WARN once, ignored);
  applied to shell tool calls (`run_terminal_command`, `Bash`; command from input key `command`)
  with P1.
- Segment-aware (third pass, `shared/shell-command-skip.ts:34-70,104`): split the command on
  `&&`, `||`, `;`, `|`, newline outside quotes; skip only when every segment matches. Any `$`,
  backtick, backslash, redirect, subshell or unbalanced quote = do not split, test the whole
  command only. Without it `cd repo && cargo test` would be dropped by the default pattern.
- Token effect: saves.
- Status: done 2026-12-10 (W1).

### P4 Private-only prompt skips the turn
- Upstream: `services/worker/validation/PrivacyCheckValidator.ts:21`
  (`checkUserPromptPrivacy`), `shared/deliverables-transcript.ts:82`.
- Native today: `record_turn` strips `<private>` from the prompt but still stores a raw record
  built from the answer and tool calls.
- Change: prompt empty after `store::privacy::strip_tags` (and non-empty before) =
  `marker=skipped reason=private`, nothing stored (no prompt, observation, summary or
  `tool_uses` row).
- Token effect: neutral.
- Status: done 2026-12-10 (W1).

### P5 Excluded projects
- Upstream: `utils/project-filter.ts:76` (`isProjectExcluded`, used at session init and capture).
- Change: `[memory] exclude_projects` (string array of globs on the repo key and repo path,
  default `[]`). A match: `record_turn` not called, `inject::with_session_memory` /
  `turn_memory` / recall / read-gate notes return empty for that repo; INFO
  `op=memory.exclude project=` per excluded turn (drift review 2026-12-10: the design said once
  per session; the code logs each skipped turn in `crates/bot/src/memory_feed.rs`, doc corrected).
- Token effect: saves (nothing injected for that repo).
- Status: done 2026-12-10 (W1 capture, W3 inject).

### P6 Security observation types
- Upstream: `plugin/modes/code.json` (`security_alert`, `security_note`).
- Change: `obs.rs` type list and `MARKER_FORMAT` gain both; `inject.rs` `TYPES` gains them with
  an icon each so they render in context. Concepts and multi-mode files stay out.
- Token effect: costs ~10 input tokens per session (two words in the cached `MARKER_FORMAT`).
- Status: done 2026-12-10 (W2).

### P7 Search recency window for per-prompt recall
- Upstream: `shared/search-settings.ts:7` (90 days), applied in
  `worker/search/SearchOrchestrator.ts:84-88`.
- Change: `[memory] recall_recency_days` (default 90, 0 = off) sets `Filters.date_start` in
  `inject::recall_block` only. `mem_search` stays unbounded (the model asks for old work there on
  purpose).
- Token effect: saves (fewer stale recall lines).
- Status: done 2026-12-10 (W2).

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
  - Normalizer (`dedup/normalize.ts:14-23`): NFKC, lowercase, keep `\p{L}\p{N}\p{M}` runs
    joined by one space, trim; `\p{M}` is required, Thai vowel and tone signs are marks and
    dropping them merges unrelated Thai titles; no letter or digit left = NULL key (never merges).
  - Identity guard (`dedup/normalize.ts:31-57` `exactTitleMatch`, upstream #6747): the key only
    finds a candidate; a merge also needs the same identifier-token list from the raw titles
    (paths, operators, `C++` vs `C`, `a>0` vs `a<0`, versions). Mismatch = new row.
  - Backfill (`SessionStore.ts:551-570`, `dedup-store.ts:~150-190`): one `common::store::write`
    transaction, stamped `memory_meta.title_key_version` (same pattern as
    `ensure_segmenter_version`, `search.rs:740`) so a later normalizer change re-keys; above a row
    cap (50,000) skip with WARN `op=memory.dedup.backfill skipped rows=`.
  - Key = sha256(project, normalized title), first 16 hex.
  - `record_turn` with `Obs::Valid`: an existing row with the same key in the project = no new
    observation; `occurrence_count += 1`, `facts`/`files_*` union (caps kept), P9 reinforcement
    recorded; INFO `op=memory.obs marker=valid dedup=merged obs_id=`. The summary row is still
    written (it is per session). Raw records never merge (their titles are prompts).
- Token effect: saves (fewer duplicate rows in injected context).
- Status: done 2026-12-10 (W4). Raw records store a NULL `title_key` (never merge).

### P9 ACT-R reinforcement ranking of injected context
- Upstream: `services/reinforcement/strength.ts:17` (`ACT_R_DECAY` 0.5), `:23`
  (`MAX_REINFORCEMENT_HISTORY` 10), `rank.ts:15` (score), `rank.ts:77` (recency head),
  `persist.ts`.
- Change: column `observations.reinforced_at TEXT NOT NULL DEFAULT '[]'` (JSON epochs, newest 10)
  in the P8 step. P8 merge appends now. `inject::context_rows` reads a pool of
  5 x `CONTEXT_OBSERVATIONS` newest rows, scores
  `ln(1 + age^-d + 1.0 * sum(reinforce_age^-d))` (ages in days, floor 1 h), keeps the 3 newest
  rows as a recency head, fills the rest by score, then renders in the current date order.
- Reinforce also on the exact-duplicate path (`insert_observation_in` conflict, `store.rs:605-612`)
  without bumping `occurrence_count`; at most one reinforcement per UTC day per row
  (`strength.ts` `appendReinforcement`), so a replayed marker does not inflate strength.
- Token effect: neutral (same row count, better rows).
- Status: done 2026-12-10 (W4).

### P10 Specificity-ranked read-gate notes
- Upstream: `cli/handlers/file-context.ts:89` (`deduplicateObservations`: one per session, +2 if
  the file is in `files_modified`, +2 when <= 3 files, +1 when <= 8; fetch 40, show 15).
- Native today: `lookup::observations_by_file` (`lookup.rs:51`) is newest-first with a plain
  `LIMIT`; the read gate shows 3.
- Change: fetch 40, score as upstream, one per `memory_session_id`, ties newest first, cut to the
  caller's limit.
- Token effect: neutral.
- Status: done 2026-12-10 (W5).

### P11 Context budget fit by binary search
- Upstream: `services/context/ContextBudget.ts:56-128`.
- Native today: `inject::render_context` halves `n_sessions`, then `n_obs`, until the text is
  <= `CONTEXT_OUTPUT_LIMIT` (`inject.rs:396-408`): one char over can drop half the rows.
- Change: keep the order (sessions first, then observations) but binary-search the largest count
  that fits at each stage.
- Token effect: neutral to slightly more context kept inside the same 10,000-char cap.
- Status: done 2026-12-10 (W2).

### P12 FTS merge and `tool_uses` retention
- Upstream: `services/infrastructure/FtsMaintenance.ts:60` (bounded FTS5 `merge`),
  `services/sqlite/tool-uses.ts:576` (`purgeLinkedToolUses`).
- Change: the `memory_feed::loops` maintenance tick runs `INSERT INTO <fts>(<fts>) VALUES('merge', 200)`
  on each memory FTS table, bounded; `[memory] tool_uses_keep_days` (default 30, 0 = keep) deletes
  older `tool_uses` rows. INFO `op=memory.maint fts_merged= tool_uses_deleted=`.
  - Plain age delete, not upstream's linked-only purge (`tool-uses.ts:576`): native never links a
    `tool_uses` row (`observation_id` is `None` at insert, `obs.rs:279`), so linked-only would
    delete nothing. A negative or unparsable value = 0 (keep), never a purge
    (`shared/retention-days.ts`).
  - Same change: `PRAGMA journal_size_limit = 4194304` in `common::store` open
    (`common/src/store.rs:75-89`; upstream `sqlite/connection.ts:~107-125`) so the WAL file
    shrinks after a checkpoint. Not `auto_vacuum` (only applies to an empty DB).
- Token effect: neutral.
- Status: done 2026-12-10 (W6). An unparsable `tool_uses_keep_days` falls back to the default 30
  (`Settings::int`), not 0; a negative value clamps to 0 (keep).

### P13 Memory doctor
- Upstream: `worker-service.ts` `doctor` / `status` commands.
- Change: `!memory doctor` (bot reply, owner-facing, `t!` text) via one resolver
  `memory::doctor::report(conn, project)`: row counts (observations, summaries, prompts,
  tool_uses), FTS integrity (`INSERT INTO <fts>(<fts>) VALUES('integrity-check')`), segmenter
  version stamp, orphan `obs_files`/`tool_uses`, merged-duplicate count (P8), and the marker
  outcome rate per backend/model from a new `obs_outcomes` counter table (written by
  `record_turn`, one row per day x backend x model x outcome).
- Extras (third pass; `DataRoutes.ts:604-646`, `npx-cli/commands/doctor.ts`, `tool-uses.ts:~520`):
  first-row date, DB file size, `tool_uses` count per tool, ok/warn/fail per check.
- Repair at open (`SessionSearch.ts:181-270`, upstream #3609): `Feed::open` checks the 3+3 FTS
  sync triggers exist and `count(content) == count(fts)`; a gap runs
  `INSERT INTO <fts>(<fts>) VALUES('rebuild')`, re-creates missing triggers, INFO
  `op=memory.fts.repair table= reason=`. A write while triggers are missing later fails with
  "database disk image is malformed". Doctor shows the last repair.
- Token effect: neutral (owner command, no LLM).
- Status: done 2026-12-10 (W7). Trigger repair slices the released `store::SCHEMA` text
  (`doctor::trigger_sql`), so it cannot drift from the schema.

### P14 Rank fusion tie-break and per-list dedup
- Upstream: `shared/reciprocal-rank-fusion.ts:20-37`.
- Native today: `search.rs:527-538` breaks equal scores by lower id (the older row) and adds a
  score each time an id repeats inside one list.
- Change: one `seen` set per list; ties by epoch desc, then id desc.
- Token effect: none.
- Status: done 2026-12-10 (W8).

### P15 Any-term OR query: dedup and cap
- Upstream: `SessionSearch.ts:~495-720` (`buildFTSAnyTermQuery`, `pickRareTokens`; upstream #4804:
  an OR over a long prompt ran for minutes on a big store).
- Native today: `any_term_query` (`search.rs:226-236`) quotes and ORs every token: no dedup, no
  cap; `mem_search` queries reach 500 chars.
- Change: case-insensitive dedup, at most 40 terms. Second step (M): drop tokens whose document
  frequency is >= 30% of rows (`fts5vocab` temp table), rarest first.
- Token effect: none (fewer noisy hits).
- Status: done 2026-12-10 (W8); df drop reads a `temp.<table>_fts_vocab` fts5vocab over the
  unicode61 index, skipped below 20 rows; all-common keeps the rarest token.

### P16 Wider candidate window before the title rerank
- Upstream: `services/worker/ProgressiveMemorySearch.ts:37,53-55` (hydrate `max(limit, 100)`,
  upstream #4865).
- Native today: `mem_search.rs:849` passes `options.limit` (<= 20) to `backend.search`; the title
  rerank in `lookup.rs` only reorders those rows, so an exact title match ranked 21st is lost.
- Change: fetch `max(limit, 100)`, rerank, then cut to `limit`.
- Token effect: none (same rows shown, better ones).
- Status: done 2026-12-10 (W8).

### P17 Prompt search: all terms, any order, BM25
- Upstream: `SessionSearch.ts:1360-1378,1399-1460` (`searchUserPromptsByRelevance`, k1 1.2,
  b 0.75, ties newest first).
- Native today: `search.rs:721` matches `prompt_text LIKE %whole query%`, date order only:
  "auth token bug" matches only those words adjacent and in that order.
- Change: one LIKE per term (reuse `substring_terms` `search.rs:279`, `like_pattern` `:307`),
  BM25 score in Rust, ties newest first.
- Token effect: none.
- Status: done 2026-12-10 (W8); idf over the matched candidate set, newest 1000 matches scored
  (`PROMPT_BM25_CANDIDATES`, `ponytail:` ceiling).

### P18 Per-session cap on recall hits
- Upstream: `SearchRoutes.ts:731-735,777-787` (`..._INJECT_MAX_PER_SESSION`; fetch 3x, keep N per
  session).
- Native today: `inject::recall_block` (`inject.rs:124-146`) takes the top 5 by rank, often 5 rows
  of one session.
- Change: fetch 15, keep at most 2 per `memory_session_id`, cut to 5.
- Token effect: none to saves (fewer near-duplicate lines).
- Status: done 2026-12-10 (W8).

### P19 Failed tool calls give no file evidence
- Upstream: `services/worker/agents/ResponseProcessor.ts:86,120` (`toolResponseIndicatesError`,
  upstream #5371).
- Native today: `experience/trace.rs:185-209` (`touched_paths`) takes every call's paths; a denied
  or failed edit lands in `files_modified` and `obs_files`.
- Change: skip a call whose `tool_response` has `is_error`/`isError` true or the backend's error
  shape. Step 0: check which backends fill `tool_response` (`push_call` `trace.rs:225` sets
  `Null`; `attach_result` fills it later) and test each shape.
- Token effect: none to saves (fewer wrong read-gate notes).
- Status: done 2026-12-10 (W9). Skip signals: `is_error`/`isError` true, `status`
  `failed`/`error` on the result carrier; non-zero exit and an unattached (Null) result keep
  their paths. Codex/ACP shapes inferred from code, no recorded fixture.

### P20 `./` path spelling
- Upstream: `services/sqlite/observations/get.ts:~25-46` (upstream #2691).
- Native today: `store::normalize_path` (`store.rs:379-387`) keeps a leading `./`, so `./src/a.rs`
  and `src/a.rs` are two `obs_files` paths.
- Change: strip a leading `./` (write and read side); old rows: `observations_by_file` also asks
  for the `./` form (no row rewrite).
- Token effect: none.
- Status: done 2026-12-10 (W9).

### P21 Title hygiene: grapheme-safe cut, whitespace collapse
- Upstream: `sdk/parser.ts:46-48,477-496` (grapheme cut), `cli/handlers/file-context.ts:176-194`
  (`[\r\n\t]+` and `\s+` to one space).
- Native today: `obs.rs:69-71` `cut` takes chars, so a Thai cut can orphan a mark; `text_field`
  (`obs.rs:63-67`) keeps `\n` in a title, and `inject.rs` / `read_gate.rs` `note_line` print it raw:
  a newline splits a context row and can fake an `ID TIME` line.
- Change: `cut` iterates `unicode_segmentation` graphemes (already a `crates/memory` dependency);
  titles collapse whitespace in `text_field`.
- Token effect: none.
- Status: done 2026-12-10 (W9); summary keeps its newlines.

### P22 Wider secret pattern set
- Upstream: `utils/redaction.ts:116-279` (~50 vendor patterns, grown every release 17.1-17.3).
- Native today: `common::redact` has 10 patterns (`redact.rs:28-52`); no JWT, PEM private key,
  Stripe, GitLab, Hugging Face, npm, `ya29`, Sendgrid, URL credentials (`scheme://user:pw@`),
  cookie header. Every stored memory field and the log redactor use it (`store.rs:395-398`).
- Change: add the fixed-shape, high-precision ones only (native rule `redact.rs:25`), one test
  vector each plus a no-false-positive test on code.
- Token effect: none.
- Status: done 2026-12-10 (W10): private-key, jwt, stripe, gitlab, huggingface, npm, ya29,
  sendgrid, URL password, cookie header ([logging](../logging.md)).

### P23 Keyed-value redaction, off by default
- Upstream: `utils/redaction.ts:28-80,544-612,623` (`*_TOKEN`/`*_SECRET`/`*_API_KEY`/`*_PASSWORD`
  keys in env, JSON and query form; value >= 8 chars with a letter; `genericEnabled` off).
- Native today: `ENV_ASSIGN` (`redact.rs:57-66`) knows 9 fixed names; `DB_PASSWORD=...` or
  `"client_secret": "..."` are stored as is.
- Change: one generic rule built on `is_secret_name` (`redact.rs:249`), behind a new switch
  (default off, upstream turned it off for false positives).
- Token effect: none.
- Status: done 2026-12-10 (W10): `common::redact::scrub_keyed`, `[memory] redact_keyed_values`
  (false), memory store path only; read once at `Feed::open`.

### P24 Bounded redaction input
- Upstream: `utils/redaction.ts:300-345` (`MAX_INPUT_CHARS`).
- Native today: `store::clean` redacts the whole text, then caps to `FIELD_MAX_CHARS` (8,000): a
  multi-MB tool output is scanned in full.
- Change: clip to 2 x `max` before redacting (Rust `regex` is linear, so this bounds CPU only).
- Token effect: none.
- Status: done 2026-12-10 (W10).

### P25 Image and base64 payload elision
- Upstream: `sdk/prompts.ts:234-260,367` (`stripImagePayloadsFromField`, `elideDataImageUrl`).
- Native today: a `data:image/...;base64,...` in a tool response fills the 8,000-char
  `tool_uses.tool_response` and shows in `mem_search` hits.
- Change: replace a data URL or base64 run over 1,024 chars with `<elided N bytes>` in
  `obs::tool_text` before `clean`.
- Token effect: saves.
- Status: done 2026-12-10 (W9).

### P26 Head-and-tail truncation
- Upstream: `shared/text-truncation.ts:2-13` (`retainTextHeadTail`), `sdk/prompts.ts:388-396`.
- Native today: `cap_chars` and the raw record (`obs.rs:145-160`) keep the head only; a Bash
  result's test summary or final error at the end is lost.
- Change: 60% head + 30% tail with `[... N chars ...]` for `tool_uses.tool_response` and the raw
  record result (`common::text::clip_tail` exists).
- Token effect: none (same cap).
- Status: done 2026-12-10 (W9); `obs::head_tail`, grapheme-safe; `tool_response` cut to
  `FIELD_MAX_CHARS - 40` so the marker survives `clean`.

### P27 Slim and correct the context header
- Upstream: `services/context/ContextBuilder.ts:174-186`, `sections/HeaderRenderer.ts:8-13`.
- Native today: `inject.rs:313` prints `Fetch details: get_observations([IDs]) | Search:
  mem-search skill` and `:388-393` `Access Nk tokens ... via get_observations([IDs]) or
  mem-search skill`; no such tool exists natively (`mcp_memory.rs`: `mem_search`, `outline`,
  `unfold`). `:317-326` prints the Stats line.
- Change: Fetch line names `mem_search`; drop the Stats line and the Access footer.
- Token effect: saves ~50-70 tokens per session start (the only pick that fixes a wrong hint).
- Status: done 2026-12-10, shipped ahead of the rest of the design (owner order).

### P28 Read-gate deny floor 32 KB
- Upstream: `cli/handlers/file-context.ts:41-51` (`FILE_READ_GATE_DENY_MIN_BYTES`; upstream eval:
  on a 19 KB file the gate cost +20% tokens on Opus, on 49 KB it saved 32-35%).
- Native today: `read_gate.rs:18` `MIN_BYTES = 1500`; `Context.min_bytes` exists but no config
  sets it.
- Change: `[memory] read_gate_min_bytes` (default 32768) feeds `Context.min_bytes`. Check that
  `.md`/`.toml`/`.yaml` give a blank outline (`read_gate.rs:292-310`), else skip them in
  `candidate()` (upstream `UNGATED_LANGUAGES`).
- Token effect: saves (no forced extra turns on small files).
- Status: done 2026-12-10 (W12): wired in `claude_env::read_gate_context` via
  `read_gate::write_context_with`; `.md`/`.toml`/`.yaml`/`.yml`/`.json` have no outline parser
  (`codegraph/parse.rs`), so `candidate()` skips them (`UNGATED_EXTENSIONS`).

### P29 Ranged read that is a full read
- Upstream: `file-context.ts:239-287,314-370` (offset <= 1 and no limit, or limit >= file line
  count, counts as full; line count read in 64 KB chunks).
- Native today: `read_gate.rs:200-204` passes any Read with an `offset` or `limit` key
  (`offset: 0`, `limit: 99999`).
- Change: apply the same test before the pass.
- Token effect: saves.
- Status: done 2026-12-10 (W12): `covers_whole_file`, `count_lines` (64 KB chunks); a
  non-integer range or failed count lets the read pass (WARN).

### P30 Forget one observation
- Upstream: `DataRoutes.ts:251-253,573-601` (`DELETE /api/observation/:id`, summary, prompt).
- Native today: deletes only by whole repo or thread (`forget.rs:301`) and curated rows
  (`curated/rows.rs:89`).
- Change: `!memory forget <obs id>` (owner only, `t!` reply, project-checked); `obs_files`
  cascades (`store.rs:102`), `tool_uses.observation_id` is `SET NULL`; FTS rows follow the
  delete trigger.
- Token effect: none.
- Status: done 2026-12-10 (W13): owner-only through `Dispatcher::hears` like every `!memory`
  subcommand; another repo's id answers not-found.

### P31 File lookup by folder (optional, last)
- Upstream: `SessionSearch.ts:1076-1296` (`findByFile`, `hasDirectChildFile`).
- Native today: `observations_by_file` is an exact path match; `Filters.files` is a substring.
- Change: a folder path matches direct children only (`LIKE 'dir/%'` then a Rust filter).
- Token effect: none. Low value; build only if the read gate or `mem_search` gets folder queries.
- Status: done 2026-12-10 (W14).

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
7. W7 doctor (P13 with extras and FTS repair at open): `crates/memory/src/doctor.rs` (new),
   `obs_outcomes` migration, `crates/bot/src/memory_ui.rs`, `memory_feed.rs` open; tests
   `crates/memory/tests/doctor.rs`, bot memory_ui tests.
8. W8 search quality (P14, P15, P16, P17, P18): `search.rs`, `mem_search.rs`, `lookup.rs`,
   `inject.rs`; tests `crates/memory/tests/{store_search,mem_search,inject}.rs`.
9. W9 capture hygiene (P19, P20, P21, P25, P26): `experience/trace.rs`, `store.rs`, `obs.rs`,
   `lookup.rs`; tests `crates/memory/tests/{experience_trace,obs,lookup}.rs`. P8's normalizer and
   P21's cut share `obs.rs`: run W9 after W4.
10. W10 redaction (P22, P23, P24): `crates/common/src/redact.rs`, `store.rs`,
    `config.example.toml` (P23 switch); tests `crates/common/tests/{redact_rules,redact_scrub}.rs`, `crates/memory/tests/obs.rs`.
11. W11 context header (P27): `inject.rs`; tests `crates/memory/tests/inject.rs` (fixtures that
    pin the header change in the same step).
12. W12 read gate (P28, P29): `crates/bot/src/read_gate.rs`, `config.example.toml`
    (`read_gate_min_bytes`); tests bot read-gate tests.
13. W13 forget one (P30): `crates/bot/src/forget.rs`, `memory_ui.rs`; tests
    `crates/bot/tests/forget.rs`.
14. W14 folder lookup (P31): `crates/memory/src/lookup.rs`; tests `crates/memory/tests/lookup.rs`. Built on owner order 2026-12-10.
Independent groups (disjoint files): W10, W12, W13 can run beside W1-W9; the rest share
`obs.rs`/`inject.rs`/`search.rs` and run in order.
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
- `cargo test -p memory --test all store_search`
- `cargo test -p memory --test all mem_search`
- `cargo test -p memory --test all experience_trace`
- `cargo test -p common redact`
- `cargo test -p bot --test all memory_feed`
- `cargo test -p bot --test all read_gate`
- `cargo test -p bot --test all forget`
- `cargo xtask check-config`
- `cargo xtask test --all` once at the end (milestone rule).

## Outcome (2026-12-10)
- Shipped: P1-P30 in W1-W13, P31 in W14 (`b8d20eb`); TODO sections UP and OM moved to
  [done-log](../done-log.md).
- Drift review (reviewer, read-only): 29 of 30 picks matched; P5 logged per excluded turn, not once
  per session: design corrected, code kept.
- Follow-up beyond the picks: `mem_search` drops rows of `exclude_projects` repos (`0788b45`,
  `MemSearch::with_exclude`, [memory-api](../memory-api.md)); globs match the repo key only there,
  since stored rows carry no path.
- Deviations: P23 keyed-value redaction is memory-store only (`store::set_redact_keyed`, read once at
  `Feed::open`); P28 wiring lives in `claude_env::read_gate_context` (`write_context_with`); P30
  answers not-found for another repo's id.
- Known ceilings: P31 folder query scans every row under the folder before the direct-child filter
  (`ponytail:` in `lookup.rs`); P17 BM25 ranks only the newest 1000 prompt matches; P15 df drop is
  skipped below 20 rows.
- Unverified: `!memory doctor` / `!memory forget` in a real Discord client; `Feed::open` calling
  `repair_fts` (no test); P19 codex/ACP error shapes (inferred, no recorded fixture); P3 and P12
  defaults approved only with the design.
