# session store (per-thread files)

Thread dir files, transcript, pending markers, prompt
files, rules injection. Repo identity (session store, registry) is M4, not here.

## Files
- `crates/bot/src/session.rs`: `SessionStore`, `GITIGNORE`, `THREAD_EFFORTS`, `FORCE_NEW_FILE`,
  `LOCAL_CTX_PROFILES` / `local_ctx_profile`, `sessions_dir`, `job_io_paths`,
  `read_text_lossy`, `backend_error_messages`, `preserve_job_logs` (`PRESERVED_LOG_KEEP` 20; not wired: only tests call it, `TODO.md` PB.7),
  `expected_child_image`, `is_pid_running_as`; re-exports `looks_degenerate` +
  `DEGENERATE_*` from `runner` (one copy).
- `crates/bot/src/session/transcript.rs`: `Entry`, `load`, `append`, `render_md`,
  `render_compacted`, `condense_result`, `strip_injected_blocks`, `last_claude_turn_age_s`,
  `INJECTED_BLOCK_HEADERS`, `ARCHIVE_DIR` / `LOG_JSON` / `LOG_MD`.
- `crates/bot/src/session/pending.rs`: `Pending` (`pending_jobs` table), `Marker`, `SCHEMA`, `now`.
- `crates/bot/src/session/rules.rs`: `Rules`, `global_rules_sync`, `sync_claude_settings`,
  `merge_settings`, `claude_settings_patch`, `GLOBAL_RULES_MARKER`, `RULES_VIA_*`.
- Tests: `crates/bot/tests/{session,session_transcript,session_pending,session_rules,local_ctx_profile}.rs`.

## Layout
- `SessionStore::new(data_dir, default_backend, db)`: threads in `<data>/sessions/<cid>/`,
  transcript in the `transcript` table of `db` (bot DB, `bot::MIGRATIONS` applied; owner gate A,
  2026-10-22: every session collection is a table, never `chat_archive/` files). `dir(cid)` creates nothing; `prepare(cid)` creates it + writes
  `.gitignore`; `Err` = Thai text `❌ เกิดข้อผิดพลาดขณะสร้างโฟลเดอร์เซสชัน: …`.
- Thread files: `backend.txt`, `model.txt`, `effort.txt`, `local_ctx.txt`, `<name>.txt`
  (`pin_claude_value`), `pending_repo.txt`, `sub_agent_rules.md` (the rules a sub-agent reads,
  `Rules::write_payload`; was `backend_rules.md` until 2026-11-23, a stale copy of that name
  may sit in old session dirs, nothing reads it), `harness_force_new`, `<backend>_session_id.txt`,
  `logs/job_<id>.{stdout,stderr}`. Blank file = unset; `None`/`""` setter removes the file.
- Setters refuse unknown values (nothing written, `false`): effort outside `THREAD_EFFORTS`,
  local ctx profile outside `LOCAL_CTX_PROFILES` (case-sensitive), backend `backend_from_label`
  cannot map. A stored value no longer valid reads `None`.

## Backend resolution
- `get_backend`: cache, then `backend.txt` (alias map), then the last transcript entry's backend,
  then `default_backend` (`BootSettings::backend`). Hit is cached until restart; `set_backend`
  updates cache + file. `bind_from_thread_name`: a name whose box names a backend rebinds.

## Local ctx profile (`!eval` writes it)
- Profiles `128K` (100000 / rollover 80000) and `80K` (72000 / 32000); both below the llama-server `--ctx-size` 131072. Owner 2026-11-03: `256K` (160000 / 100000, for 262144) retired with the smaller server window; a stored `256K` now reads as none.
- Reader: `SessionStore::get_local_ctx(cid)` in `crates/bot/src/backends/harness_turn.rs`. `budget`
  goes to `profile_env` and the compact window, `rollover` is the rollover threshold; no thread
  profile = the `[profile_*]` `context_tokens`.

## Transcript
- `append_transcript(cid, backend, prompt, result)`: stores the owner's message only (owner
  2026-11-07). `Jobs::run_job` passes the owner's text from before any block (design
  prompt-injections step 1: the rendered `[Task]` / `[Harness context ...]` prompt is never
  stored); job recovery passes the pending marker's bare prompt. `transcript::strip_injected_blocks` drops the bot's prefixes (`INJECTED_PREFIXES`:
  failed memory writes, unreadable marker feedback, folded new-thread rules up to
  `clear::OWNER_MESSAGE_LABEL`)
  and cuts at the first appended block (`INJECTED_BLOCK_HEADERS`: goal/gates/preferences/markers,
  fresh-session memory sentinel, recall, job memory, tree watch, memory nudge, language anchor). A new block
  the bot adds to a turn prompt gets its header there. Then a repo-instruction prompt
  (`dispatch::pending_repo_path`) only overwrites `pending_repo.txt` (latest wins); any other turn
  inserts one `transcript` row `(channel_id, backend, prompt, result, timestamp)` (`transcript::SCHEMA`,
  index `(channel_id, id)`; write failure debug-logged). `load_transcript` = rows by `id`; read
  failure = `[]`. No `log.t` file: `render_md` is a pure function.
- `render_compacted` (rollover seed, claude cold restart) strips each prompt the same way and skips
  a stored repo instruction (rows written before 2026-11-07 kept the folded first turn).
- Incident 2026-11-07 (job 7f9ca663, OtherRepo thread): the first turn was stored whole (34.6k chars:
  folded rules + repo instruction + carry-over); `CLAUDE_SEED_MAX_CHARS` 32000 cut its `### [anvil]`
  heading, so the rolled-over session read "go into the repo and wait" as the current order,
  re-read README and only waited. Fixed by the two rules above; smoke S11.146.
- `last_turn_age_s(cid)`: seconds since the newest **claude** turn (other backends never warmed
  claude's prompt cache); `None` = no claude turn or NULL timestamp.
- `render_compacted(entries, n)`: cold-cache restart history instead of `--resume`; last `n`
  (min 1) verbatim, older via `condense_result(700, 400)`; prompts pass `strip_injected_blocks`.
  Keep the texts byte-equal.
- `condense_result` counts chars, not bytes (Thai safe).

## Force-new (`!harnessnew`)
- `arm_force_new(cid)` writes `harness_force_new`; `consume_force_new(cid)` deletes it and
  answers `true` once. Undeletable marker = `false` + warn (else every turn starts fresh).
- `arm_force_new` keeps `<session>/sub_agents.json` (degenerate-reply recovery and the learning
  teacher call it). Only `!harnessnew` also calls `forget_sub_agent_models(cid)` (via
  `JobControl::forget_sub_agent_models`, after a successful arm), which deletes it
  (`SUB_AGENTS_FILE`, the per-thread sub-agent model mapping the harness owns,
  [design](designs/sub-agent-model-selection.md#session-mapping-store)). Missing file = nothing;
  another delete error = ERROR `op=session.forget_sub_agent_models`. Test
  `session_transcript::arm_force_new_keeps_the_sub_agent_mapping_and_only_forget_deletes_it`.

## Pending jobs (crash recovery)
- `Pending` over a `rusqlite::Connection`: `write`, `update_pid`, `delete`, `load_all`.
- `SCHEMA` is a `bot::MIGRATIONS` step; architecture Open 2 resolved as the table (owner gate A,
  2026-10-22). Boot-time recovery wiring: M3.10.

## Rules
- `Rules::with_line(line)`: appended to the payload after a blank line (an empty payload = the line
  alone); boot passes `craft::rule_line` ([craft](craft.md#rules-line)), so it also reaches synced global files.
- Payload: `<data>/prompts/backend_rules.md` override else the embedded copy `assets/prompts/backend_rules.md`
  (`session::rules::BACKEND_RULES`, `include_str!`, passed by `lifecycle::wiring::build`); eval:
  `eval_rules.md`, embedded `""` (no eval copy shipped). Embedded copy: ctx sandbox uses `"$SAENGHARNESS_CTX_EXE" ctx run|file|search`; commit trailer
  dropped ("no trailer unless the repo's rules give one"; owner wants one: put it in the override).
  Edit the asset, rebuild; keep it repo-agnostic. Before 2026-10-22 boot passed `""`, so priming and
  the `!clear` re-prime were skipped (`rules: payload empty`). Test: `shipped_payload_is_a_real_payload`.
- Sub-agent payload (owner 2026-11-23, separate from the main thread's): `<data>/prompts/sub_agent_rules.md`
  override else the embedded `assets/prompts/sub_agent_rules.md` (`session::rules::SUB_AGENT_RULES`,
  `Rules::with_sub_agent`, passed by `lifecycle::wiring::build`), plus the same `with_line`.
  `Rules::sub_agent_text()` resolves it; a `Rules` built without a sub-agent text (tests, hand
  rigs) falls back to `payload_text()` with WARN `rules: sub-agent payload fallback`, so a child
  is never ruleless. Content: a child's role (one task from its caller, no owner in the
  conversation, no nested `agent`), Precedence (repo rules win, except push / merging into another
  branch / branch switch: the caller's, over any repo rule or task order, so `commit and push`
  means commit only; 2026-11-28, a coder took a strike for pushing on a repo rule), scope +
  safety (own worktree, no push/reset, tests it changed only), bug-report-as-hypothesis, logging, commits (own branch, hooks never bypassed, never
  push), docs-same-change, token discipline, lazy-build + TDD, and an English terse report to the
  caller. Deliberately absent: `/clear`, Multi-item triage, DEFAULT_SKILLS approval gates, Thai
  chat rule, leanrea (its own embedded skill since 2026-11-29, no longer in `backend_rules.md`: test
  `session_rules::main_payload_stays_in_budget_and_has_no_leanrea_block`; that test also caps
  `backend_rules.md` at 21,000 B counted without `\r`, so a CRLF checkout measures the same as LF,
  since 2026-12-07). Tests `session_rules::shipped_sub_agent_payload_is_a_real_child_payload`,
  `write_payload_puts_the_sub_agent_rules_in_the_sub_agents_file_and_an_empty_one_writes_nothing`.
- `Rules::write_payload(path)` (owner 2026-11-21): [`sub_agent_text`](#rules) written to
  `<session dir>/sub_agent_rules.md` (`SUB_AGENT_FILE`; unchanged content not rewritten; `false`
  = empty payload, nothing written). `backends::harness_turn` writes it on every Anvil turn and
  names it in `SAENGHARNESS_BACKEND_RULES_FILE`, which every sub-agent inherits: a child never sees
  the new-thread fold, so its own system prompt fences the payload
  ([harness](harness.md#system-prompt)). Not in `GITIGNORE`: every bot turn runs
  `--read-allow-all`, so the ignore files hide nothing from the model anyway.
- `SAENGHARNESS_GLOBAL_RULES_SYNC` (`[saengharness] global_rules_sync`, default on (owner 2026-11-06),
  [config](config.md#bot-settings-botlifecyclebootsettingsfrom_settings)): off = no global file
  read or written, rules travel in the new-thread prime (`RunBackend::prime_sections`,
  [jobs](jobs.md#flow-run_job)) and the `!clear` re-prime. On = `sync_global_rules` writes the payload to
  `~/.claude/CLAUDE.md` (or `<config_dir>/CLAUDE.md`) / `~/.gemini/GEMINI.md`, foreign file copied
  to `.bak` once, claude also gets `sync_claude_settings`.

## Notes
- No legacy transcript migration (`transcript.json/.md` in the session dir): fresh data only.
- Force-new marker is `harness_force_new`.
- `save_pending_repo` skips `record_repo` (repo identity, M4).
- `Entry` keeps only `backend`/`prompt`/`result`/`timestamp`; a `null` backend renders `?`.
- Pending markers are table rows, not JSON files (Open 2).

## Maintenance
- New thread file: add it to `GITIGNORE` if it holds state, a setter/getter pair on `SessionStore`, a
  roundtrip test in `tests/session.rs`, a row under Layout.
- Transcript texts change: update the matching test in `tests/session_transcript.rs` (it pins them).

## Log lines
`crates/bot/src/session/rules.rs`.
- INFO `rules: payload source`: `name`, `source` = `data-dir override` | `embedded`, `path`, `len`. Fires on every read.
- WARN `rules: payload empty`: trimmed text empty (`name`, `source`, `path`); no rules reach the backend.
- WARN `rules: override unreadable`: `<data>/prompts/<name>` exists but read failed; embedded used.
- `sync_global_rules`: INFO `rules: global sync skipped` (gate off / no target file), WARN same message for an empty payload; INFO `rules: global sync unchanged` | `rules: global sync written` (`len`); WARN `rules: global file backed up` (`backup`); WARN `rules: global sync failed` (`error`).
- `sync_claude_settings`: INFO `rules: claude settings unchanged` | `rules: claude settings patched`; WARN `rules: claude settings skipped` (invalid JSON / unreadable / not an object, `reason`); WARN `rules: claude settings patch failed`.

`crates/bot/src/session.rs`, `session/{pending,transcript}.rs`.
- INFO `session: dir prepared` (`channel`, `path`); WARN `session: dir not created` (Thai error returned) | `session: gitignore not written`.
- WARN `session: setting not saved` | `session: setting not cleared` (`channel`, `path`, `error`): a `*.txt` thread setting write failed.
- INFO `session: backend set` (`channel`, `backend`); INFO `session: backend refused` (`reason` = `unknown backend`); INFO `session: backend bound from thread name`.
- `session: backend resolved` (`channel`, `backend`, `reason`): INFO for `file` | `transcript` (cache miss, then cached); DEBUG for `default`. No line on a cache hit.
- INFO `session: effort refused` | `session: local ctx refused` (unknown value, nothing written).
- INFO `session: pin written` (`channel`, `name`, `value`); DEBUG `session: pin kept`.
- INFO `session: pending repo saved` / WARN `session: pending repo not saved` (`path`).
- INFO `session: force-new armed` / `session: force-new consumed`; WARN `session: force-new marker not cleared`.
- WARN `session: carryover mute not stored` (`repo`, `error`); success line is `clear: carryover muted`.
- Job logs: WARN `session: logs dir not created, job logs not kept` | `session: job log not preserved` | `session: job logs not pruned`; WARN `job: backend error` (`job`, `len`, `preview` 120 chars), once per backend error event; DEBUG `session: stale job log not removed`.
- Transcript: INFO `transcript: appended` (`channel`, `backend`, `len` stored prompt chars, `stripped` chars dropped, `result_len`); INFO `transcript: append skipped` (`reason` = `pending repo prompt`); WARN `transcript: turn not appended`; WARN `transcript: not read, using empty`; DEBUG `transcript: loaded` (`count`).
- Pending markers: INFO `pending: marker written` (`job`, `channel`, `backend`, `len`) / WARN `pending: marker not written`; INFO `pending: pid recorded` (`pid`, `path` = cli image) / WARN `pending: pid not recorded` (`reason` = `no marker` or `error`); INFO `pending: marker deleted` / WARN `pending: marker not deleted`; INFO `pending: markers loaded` (`count`, boot recovery); WARN `pending: bad marker row skipped` | `pending: markers not read, recovering none`.
- WARN `session: read output failed`: `path`, `error`, `reason`; `read_text_lossy` returned empty text (a missing file stays silent).
