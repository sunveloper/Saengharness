# Memory store and search (M4.2)

Observation memory: what `memory::obs::record_turn` records per session, and the search the MCP server /
context injection read. SQLite store and search modelled on the memory worker.

## Files
- `crates/memory/src/store.rs`: `SCHEMA`, row types, CRUD, caps, session id, path rule.
- `crates/memory/src/store/privacy.rs`: `strip_tags`.
- `crates/memory/src/search.rs`: segmentation, search paths, filters, ICU version stamp.
- Tests: `crates/memory/tests/store_search.rs` (`cargo test -p memory --test all store_search::`).

## Schema
- One migration step `store::SCHEMA` (crate `memory`); `memory::MIGRATIONS` (defined in `store.rs`, re-exported from `lib.rs` so `lib.rs` stays declarations only for the coverage gate) lists every step.
- Tables: `sessions` (content/memory session id UNIQUE), `observations` (UNIQUE
  `(memory_session_id, content_hash)`), `summaries`, `user_prompts`, `tool_uses` (`tool_use_id`
  UNIQUE, `observation_id` FK SET NULL), `obs_files` (`observation_id` FK CASCADE, `kind`
  `read`|`modified`, normalized `path`), `memory_meta` (key/value).
- Step 8 `store::DEDUP_SCHEMA` (P8/P9, after `DROP_MEMORY_QUEUE`): `observations.title_key TEXT` (NULL = never merges), `occurrence_count INTEGER NOT NULL DEFAULT 1`, `reinforced_at TEXT NOT NULL DEFAULT '[]'` (JSON epoch seconds, newest 10, at most one per UTC day), index `observations_title_key (project, title_key)`. `memory_meta.title_key_version` stamps `dedup::backfill_title_keys`. Key = first 16 hex of sha256(project \0 normalized title); normalizer in `dedup.rs` (NFKC, lowercase, runs of letters/digits/marks, Thai marks kept). `insert_observation_in` stores the key and, on an exact-duplicate conflict, reinforces the row (no `occurrence_count` bump). Raw records (`insert_observation_keyed(.., false)`) store a NULL key: they never merge. Test DBs that open `SCHEMA` alone must append `DEDUP_SCHEMA`.
- Step 9 `store::OUTCOMES_SCHEMA` (P13): `obs_outcomes (day TEXT, backend, model, outcome, count INTEGER, PRIMARY KEY (day, backend, model, outcome)) WITHOUT ROWID`. `obs::record_turn` upserts +1 in its own transaction per recorded turn (outcome `valid|invalid|missing|skipped`, empty backend/model stored as `-`, UTC day); a turn skipped before the transaction (private-only prompt) is not counted. Test DBs that call `record_turn` need `[SCHEMA, DEDUP_SCHEMA, OUTCOMES_SCHEMA]`.
- `memory_meta` keys: `icu_segmenter`, `title_key_version`, `fts_last_repair` (`<epoch s>|<table>|<reason>`).
- Step 6 `store::TOOL_USES_OBSERVATION_INDEX` (owner 2026-11-02): index `tool_uses_observation`
  on `tool_uses (observation_id)`. With `foreign_keys=ON` each observation delete checks its
  `SET NULL` children; without the index that is a full `tool_uses` scan per row (`!clear` of the
  biggest repo: 97 s on a snapshot, 4.9 s with it). Test
  `migrations::the_tool_uses_observation_lookup_uses_an_index`; smoke S11.113.
- List columns (`facts`, `concepts`, `files_*`) are JSON arrays of strings.
- Epochs are ms (`created_at_epoch`); `created_at` = RFC 3339 UTC with ms.
- Three external-content FTS5 indexes per searchable table, synced by triggers:
  - `<t>_fts`: unicode61 (`categories 'L* N* Co M*'`) on the raw text columns. Latin path.
  - `<t>_fts_tri`: trigram on the same columns. Hybrid path (substring, >= 3 chars).
  - `<t>_fts_word`: unicode61 on `seg` = `word_shadow` of the text columns (Thai/CJK split
    into ICU dictionary words). Hybrid path.
- Gotcha: `seg` is computed in Rust. No store function changes stored text; an UPDATE of a text
  column must set `seg` in the same statement (`search::observation_shadow`), else the word index
  answers from the old text. Raw DELETE is safe.

## Public API (store)
- `memory_session_id(channel, project)`: `saengharness-{channel}-{sha1(normcase(project) ASCII-lowercased)[:12]}`;
  channel non-alphanumeric runs become `-`, trimmed, empty = `unknown`. normcase = Windows only.
- `normalize_path`: `\` to `/`, collapse `//`, drop trailing `/`, strip leading `./` (repeated too; `../` kept). `lookup::observations_by_file` also matches the `./`-prefixed form of each asked path (rows stored before the strip; no rewrite). An asked folder also matches direct child files (`dir/a.rs`, not `dir/sub/b.rs`): SQL `LIKE 'dir/%' ESCAPE '\'` (`%`, `_`, `\` literal) plus a Rust no-further-`/` filter; the same `./` spelling applies.
- `create_session` (idempotent, first prompt wins), `get_session`.
- `clean(text, max)`: privacy strip, trim, clip to `2 * max` chars (char-safe; bounds the redaction scan), redact (global redactor, then `scrub_keyed` when `[memory] redact_keyed_values`, set by `set_redact_keyed`), cap to `max`. A secret straddling the clip is cut, not leaked.
- `insert_observation -> Option<i64>`: None = empty title after cleaning (skipped). Duplicate
  (same session, `sha256(sid\0title\0narrative)[:16]`) returns the existing id.
- `insert_summary`, `insert_user_prompt`, `insert_tool_use` (idempotent on `tool_use_id`).
- `*_in` twins (`create_session_in`, `insert_observation_in` -> `Option<(id, fresh)>`,
  `insert_summary_in`, `insert_user_prompt_in`, `insert_tool_use_in`): same SQL inside the
  caller's transaction, no log; `log_observation` logs after commit. Used by `memory::obs::record_turn` (tool_uses rows via `insert_tool_use_in`).
- `get_observations` / `get_summaries(ids, Order)`: `Relevance` = input order.
- Rows around an anchor: `SqliteBackend::timeline` (`crates/memory/src/lookup.rs`).

## Cleaning, privacy, caps
- Every stored text: `strip_tags`, trim, `common::redact`, cap. Empty optional field = NULL.
- `strip_tags` removes balanced blocks of `private`, `memory-context`, `*-mem-context`,
  `system-reminder`, `system_instruction`, `system-instruction`, `persisted-output` (ASCII case-insensitive).
  Unclosed opener stays; `>` / close tags inside a quoted attribute do not end the opener; nested
  blocks merge; `<private-note>` is not stripped.
- Caps (chars): `FIELD_MAX_CHARS` 8000 (observation, summary, tool input/response),
  `PROMPT_MAX_CHARS` 4000 (user prompt, session prompt), no cap for a last assistant message (the observer is gone).

## Search
- `search_observations` / `search_summaries` / `search_user_prompts(conn, query, &SearchOptions)`.
- `SearchOptions { filters, order: Order, limit (default 50), offset }`.
- `Filters`: `project` (NOCASE), `types` (observations only), `date_start`/`date_end` (ms,
  inclusive), `concepts` (any; observations only), `files` (any; substring of `files_read` or
  `files_modified`/`files_edited`).
- Empty query: filter-only rows, newest first (`DateAsc` flips); no filter = `[]` + WARN.
- Query holding a Thai/Lao/Myanmar/Khmer/kana/CJK/Bopomofo/Hangul char (hybrid path):
  - >= 3 chars: word list (`_fts_word`, `segment_query` terms ANDed; None when a Thai/CJK token
    holds punctuation) and trigram list (`trigram_terms` ANDed), each `LIMIT min(limit+offset, 500)`
    by bm25, fused: `Relevance` = RRF `1/(60+rank+1)` summed (an id repeated in one list scores once per list),
    ties newer row first (epoch, then id, descending); date orders = merge + sort.
  - Fused empty, or < 3 chars: substring LIKE.
- Other queries (Latin path): `_fts` with every word token quoted and ANDed; no match: substring
  LIKE (Latin glued to ideographs); still none and >= 3 word tokens: same tokens ORed (bm25), deduped
  case-insensitively, max 40 (`MAX_ANY_TERMS`); stores with >= 20 rows drop tokens in >= 30% of
  rows (`fts5vocab` temp table `temp.<table>_fts_vocab`, rarest first); all common: the rarest one stays.
  An empty page past the last match stays empty (no fallback).
- Substring LIKE: terms = Thai/CJK runs and non-space runs, deduped, max `MAX_SUBSTRING_TERMS`
  (500, SQLite expression depth); every term in some column; `\ % _` escaped.
- User prompts: one LIKE per `substring_terms` term on `prompt_text`, all required in any order;
  project and date filters only. `Relevance` (default): the newest 1000 matches scored by BM25
  (k1 1.2, b 0.75, idf `ln(1+(n-df+0.5)/(df+0.5))` over that candidate set, length = words), ties
  newest first, then offset/limit. Date orders: plain SQL date sort.

## ICU segmentation
- `icu_segmenter` dictionary segmenter (`compiled_data`), same model family as the worker's Node ICU.
- `ICU_SEGMENTER_VERSION` must equal the `Cargo.lock` version (test enforces). Stored in
  `memory_meta.icu_segmenter`.
- `ensure_segmenter_version(&mut conn) -> usize`: call once after open. Stamp equal = 0. Else
  recompute `seg` for every row, UPDATE the changed ones (triggers resync `_fts_word`), stamp,
  return the count. Bumping `icu_segmenter`: update the const in the same change.

## Deviations from the worker
- No FK from observations to sessions; no legacy `text` column; no `merged_into_project` /
  platform-source filters.
- Tool payloads capped at 8000 chars (no 64 KB marker).
- Word index synced by SQL triggers on a Rust-computed `seg` column, not a lazy catch-up.
- Timeline probes apply the project filter.
- Strip also covers any `*-mem-context` tag.

## Maintenance
- `maint::run_maintenance(conn, now_ms, keep_days)` (memory-feed tick, [memory-feed](memory-feed.md)): `INSERT INTO <fts>(<fts>, rank) VALUES('merge', 200)` on `observations_fts{,_tri,_word}` and `summaries_fts{,_tri,_word}`; deletes `tool_uses` with `created_at_epoch` < now - `[memory] tool_uses_keep_days` days (`keys::MEMORY_TOOL_USES_KEEP_DAYS`, default 30, clamp 0..=3650, <= 0 = keep all). Observations and their FTS rows stay.
- `common::store::open` sets `PRAGMA journal_size_limit=4194304` (the WAL file shrinks to 4 MiB after a checkpoint).

## Doctor and FTS repair
- `doctor::report(conn, project) -> DoctorReport` (plain data, no UI text): row counts, first-row epoch, DB size (`page_count * page_size`), per-FTS `integrity-check`, segmenter stamp, orphan `obs_files` / `tool_uses`, merged duplicates (`sum(occurrence_count - 1)`), top-10 tools, 30-day marker outcomes per backend/model, last repair, and `checks` (`fts_integrity` fail, `segmenter` / `orphans` / `marker_outcomes` warn, else ok). Counts, tools and merged follow `project`; the rest is database-wide. Rendered by `bot::memory_ui::render_doctor` (`!memory doctor`, [curated-memory](curated-memory.md)).
- `doctor::repair_fts(conn)` (run by `Feed::open`): for `observations` and `summaries` checks the `_ai/_ad/_au` triggers exist and each FTS `_docsize` count equals the content table count. A missing trigger is re-created from the `SCHEMA` text (`doctor::trigger_sql` slices it, never a copy); every FTS table of that group, or a table with a count gap, gets `INSERT INTO <t>(<t>) VALUES('rebuild')`. Stamps `fts_last_repair`. INFO `op=memory.fts.repair table= reason=missing_trigger|count_mismatch`; an error logs ERROR and open continues.

## Log lines
Prefixes `memory-store: ` and `memory-search: `. Convention: [logging](logging.md).
- INFO `memory-store: session ready` (session, project, id).
- INFO `memory-store: observation stored` (session, project, id, kind) / `observation duplicate, kept existing` (session, id).
- WARN `memory-store: observation skipped, empty title` (session).
- INFO `memory-store: observation narrative updated` (id); WARN `narrative update skipped, no such observation` (id).
- INFO `memory-store: summary stored` (session, project, id).
- DEBUG `memory-store: prompt stored` (session, id) / `tool use stored` (session, tool, id).
- WARN `memory-store: timeline anchor not found` (anchor_id).
- INFO `memory-search: hybrid path` (table, word, trigram, fused) / `substring path` (table, rows) /
  `fts path` (table, rows) / `any-term path` (table, rows).
- WARN `memory-search: empty query and no filter, nothing to match` (table).
- INFO `memory-search: segmenter version stamped` (from, to, rows).
- `memory-store: list column invalid` WARN — `error`, `reason` (treated as empty).
- `memory-store: bad timestamp` WARN — `epoch_ms`, `reason`.
- `memory: index id not numeric` WARN — `id`, `error` (lookup).
- `memory-search: kind not serializable` WARN — `error`.
- `memory-search: reindex list invalid` WARN — `error`, `reason`.
