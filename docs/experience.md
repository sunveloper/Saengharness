# Experience store, traces, consolidation (M4.6)

Deterministic turn log the learning features read; no LLM anywhere here. Code:
`crates/memory/src/experience.rs`, `experience/trace.rs`, `experience/consolidate.rs`.
Tests: `crates/memory/tests/experience*.rs`.

## Store (`memory::experience`)
- Table `experience` + `experience_archive`, both in `pub const SCHEMA` (one migration step;
  the lead appends it to `memory::MIGRATIONS`).
- `record_experience(&mut conn, &Turn, now_epoch_s, &Limits) -> rusqlite::Result<i64>`: one row
  per finished job, `done` AND `error`. Caller fills `Turn` (incl. `active_skills`, `repo`,
  `verified`); the fn derives:
  - `source_type`: `teacher_run` when `channel == TEACHER_CHANNEL_ID` (-999), else `backend_result`.
  - `confidence` (`confidence_for`): verified true 0.95, false 0.2, teacher 0.5, status error
    0.3, else 0.6.
  - `usable_for_instruction = verified != Some(false)`; `superseded_by` NULL; `repeat_count` 1;
    `strength` NULL until consolidation.
  - `error_flags` (`error_flags(status, result)`): `is_error` status `error`; `not_installed`
    result has `CLI ไม่เจอที่ path`; `timeout` result has `ตอบช้าเกินไป`;
    `error_result_prefix` result starts with `❌`/`⚠️`/`⏱️` (copy of
    `bot::kill_job::ERROR_RESULT_PREFIXES`; memory cannot depend on bot: change both).
  - `tokens` `Null` stored as `{}`.
- Trim, same transaction as the insert: estimated bytes (text columns + 400/row) > `max_bytes`
  → keep the newest rows by id whose running size stays ≤ `max_bytes` and count ≤
  `max_entries`; delete the rest (window `SUM`/`ROW_NUMBER` over `id DESC`). Under the byte cap
  nothing is trimmed: row count alone never trims. A single row bigger than `max_bytes` is
  deleted too.
- `load_experience(&conn) -> Vec<Record>` ordered by id.

## Traces (`memory::experience::trace`)
- File `<Paths::traces_dir>/job_<id>.jsonl` (plain file, not SQLite).
- `capture_job_trace(traces_dir, job_id, stdout_log) -> io::Result<usize>`: wave 2 calls it from
  `RunHooks::before_cleanup` (runner). Each JSON line of the log becomes
  `{"type": data.type or "event", "line": <1-based log line>, "data": ...}` under a header
  `{"type":"meta","line":0,"data":{"json_lines":N,"source":"logs/job_<id>.stdout"}}`. No JSON
  line or missing log: no file, `Ok(0)`. Returns events written, meta excluded.
- `last_tool_calls(traces_dir, job_id, n) -> Vec<ToolCall>`: newest `n` calls, oldest first;
  `obs::record_turn` gets `OBSERVATIONS_PER_TURN` (40). Reads flat `tool_call`/`tool_use` +
  `tool_result` events and `message.content` blocks. Result content lists flattened to text
  joined by `\n`. Input/response over `FIELD_MAX_CHARS` (8000 chars of compact JSON) become
  `{"raw": <first 8000>}`.
- `prune_traces(dir, keep_days, now) -> usize`: removes entries (file or dir) whose newest mtime
  (dir: itself + direct children) is older than `keep_days`. Missing dir = 0. `keep_days(&settings)`.

## Consolidation (`memory::experience::consolidate`)
- `consolidate(&mut conn, now_epoch_s, &ConsolidateConfig) -> Report {scanned, merged, pruned,
  strengthened, aborted}`. Never errors. The every-`interval_s` loop is wave 2.
- Rows younger than `min_age_days` are never merged away or pruned.
- merge: key `(repo or "", signature(prompt))`, signature = lowercase, whitespace collapsed,
  first 200 chars; empty signature never merges. Newest `ts` wins (tie: later id). Winner's
  `repeat_count += ` each loser's `repeat_count` (accumulates across passes).
- prune: survivors with `decay_strength(age, status, confidence, halflife) < prune_floor`.
  `decay_strength = confidence x 0.5^(max(0, age)/max(0.5, halflife))`, rounded to 6 places.
- strengthen: writes `strength` on every survivor.
- Write-ahead: every merged/pruned row is copied to `experience_archive` (`archived_at`,
  `reason` `merge`|`prune`, all columns) before the delete, in ONE transaction; any failure
  rolls back archive and rewrite, `aborted: true`. Archive is never pruned.

## Settings
| Key | Default | Range |
|---|---|---|
| `EXPERIENCE_MAX_BYTES` | 52428800 | >= 1 |
| `EXPERIENCE_MAX_ENTRIES` | 20000 | >= 1 |
| `STORAGE_TRACES_KEEP_DAYS` | 14 | 1..3650 |
| `SAENGHARNESS_CONSOLIDATE_STEPS` | `merge,prune,strengthen` | empty = default |
| `SAENGHARNESS_CONSOLIDATE_MIN_AGE_DAYS` | 7 | 0..3650 |
| `SAENGHARNESS_DECAY_HALFLIFE_DAYS` | 30 | 1..3650 |
| `SAENGHARNESS_PRUNE_STRENGTH_FLOOR` | 0.05 | 0..1 |
| `SAENGHARNESS_CONSOLIDATE_INTERVAL_S` | 21600 | 60..604800 |

## Notes
- JSONL store became a table; monthly archive JSONL became `experience_archive`.
- `quoted_count` and the recall boost dropped from decay.
- `repeat_count` accumulates.
- Size cap is an estimate over row bytes, not the file size.
- Byte cap is exact: a few large rows cannot stay over the byte budget.
- Not here: preferences block, `!learn` / skills. Owner 👍/👎 verified marking: [feedback](feedback.md).

## Log lines
| Message | Level | Fields |
|---|---|---|
| `experience: recorded` | INFO | job, channel, status, confidence |
| `experience: record failed` | WARN | job, error |
| `experience: store trimmed` | INFO | count, keep, max_bytes |
| `experience: trace written` | INFO | job, count, path |
| `experience: traces pruned` | INFO | count, keep_days |
| `experience: trace prune skipped` | WARN | path, error |
| `experience: consolidated` | INFO | count, merged, pruned, strengthened |
| `experience: consolidation aborted` | WARN | count, error |
- `experience: trace line unparsable` WARN — `line`, `error`, `reason` (line skipped).
- `experience: mtime unreadable` WARN — `path`, `error`.
- `experience: child mtime unreadable` WARN — `path`, `error`.
