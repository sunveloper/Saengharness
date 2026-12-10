# Curated memory

Two small curated stores injected at session start, written
by the `memory` tool or a `SAENGHARNESS_MEMORY` reply line, optional owner approval.

## Where
- `crates/memory/src/curated.rs`: `Store`, `Outcome`, `CuratedSettings`, `Target`, `Mode`,
  `SCHEMA`, `RepoMemoryRows`/`RepoRow`/`RowEdit`, `PendingRecord`, `render_block`,
  `op_line`, `SESSION_HEADER`, `GUIDANCE`, `PENDING_CARD_MAX` (12).
- `crates/memory/src/curated/rows.rs`: `ObservationRows`, the production `RepoMemoryRows`.
  `curated::usage_line(entries, limit)` = the `!memory` usage head.
- `crates/memory/src/curated/threat.rs`: `scan_threats`, `threat_message`.
- `crates/memory/src/curated/marker.rs`: `MemoryTurns` (marker apply, failure feedback, review
  nudge, runtime approval switch), `json_object_after`, `take_markers(text, marker, MarkerAt)`
  (the shared marker-line parser: `(clean, raw payloads)`, `MarkerAt::LineStart` for memory,
  `Anywhere` for goal/gate/preference; ROADMAP §5.5), `MARKER`, `MARKER_FORMAT`,
  `FAILURE_HEADER`, `NUDGE`.
- Not on `take_markers` (rules differ, merging changes behaviour): `output_schema`
  (case-insensitive, markdown-wrapper prefix, last line wins, needs the line index for the
  rejected-line feedback); `marker_feedback::unreadable` (three markers per line, first occurrence only);
  `rule_check::strip_markers` (any `SAENGHARNESS_` prefix, keeps no payload). No code-fence rule
  anywhere: a fenced marker line is still a marker.
- Tests: `crates/memory/tests/curated.rs` (behaviour), `crates/memory/tests/curated_vectors.rs`
  (shared vectors `tests/fixtures/curated-vectors.json`: 32 store cases, threat, render).
  `crates/memory/tests/curated_rows.rs` (`ObservationRows`, `usage_line`).
  Run: `cargo test -p memory --test all -- curated:: curated_vectors:: curated_rows::`.

## Stores
- `user` (USER.md in model-facing text): table `user_memory`, shared by every repo.
- `memory` (MEMORY.md): per repo key, behind `RepoMemoryRows` (caller binds it; no repo bound =
  `memory` target refused, session block says only `user` is available).
- `SCHEMA` holds `user_memory` + `memory_pending`; the caller adds it as one migration step.
- Rows are deduped on read (first wins); repeated rows are deleted on the next write.
- Writes: one `common::store::write` transaction; edits diffed to `RowEdit`s (delete repeats,
  delete removed, update in place, insert new). Replace = `Update` (row id kept).
- Limits are chars of the entries joined with `"\n§\n"`.

## API (wave 2)
- `Store::new(&mut conn, &repo_rows, project: Option<&str>, &settings)`.
- `tool(&args, Mode) -> Outcome`: args `{target, action, content|new_text, old_text}` or
  `{target, operations:[...]}` (batch, all or nothing). `Outcome` serializes to a JSON object.
- `snapshot()`, `session_block()` (header + snapshot + `GUIDANCE` + `MARKER_FORMAT`; `""` when both
  stores off).
- Pending: `list_pending()`, `approve(id)`, `reject(id)`; `!memory ... all` loops over `list_pending()` (`MemoryUi::resolve`, `crates/bot/src/memory_ui.rs`).
- `MemoryTurns::new(write_approval)`: `apply_markers(text, channel, &mut store, review_turn)`
  returns `(clean reply, notices)`; `inject_feedback(prompt, channel)`;
  `review_nudge(prompt, channel, interval)`; `set_approval(bool)`.

## Rules
- Threat scan (ASCII-mode, case-insensitive, NFKC, first 65536 chars) blocks add/replace content;
  snapshot replaces a matching stored entry with `[BLOCKED: ...]` (row kept).
- `Mode.review_turn` + replace/remove (or a batch holding one): staged, `proposal_staged`.
  `Mode.approval` (`SAENGHARNESS_MEMORY_WRITE_APPROVAL` or `!memory approval`): every write staged.
- Staging dry-runs the write; failures return without a record. Each delete op pins
  `matched_entry`; approve refuses a delete without a pin and refuses a stale pin (record kept).
- Approve runs in the record's `repo_key`, not the caller's project; success deletes the record.
- Batch that would empty a non-empty store is refused.
- Marker: lines starting (after indent) with `SAENGHARNESS_MEMORY` are stripped; failures wait
  under `FAILURE_HEADER` and go in the turn-end "fix markers" button's turn (never the next
  prompt; [owner-pressed](prompt-injections.md#owner-pressed-never-automatic)). Any marker write
  resets the review counter.

## Owner side (`!memory`, card, turn hooks)
- `crates/bot/src/memory_ui.rs`: `MemoryUi` (`open(db, CuratedSettings)`, `approval()`,
  `session_block(project)` for the system-prompt injection, `take_failures`, `review_due`,
  `review_turn`, `after_turn`,
  `command(project, args) -> Reply`, `list_text`, `card()`, `click(custom_id) -> CardClick`),
  `project_of(repo_path)`, `pending_embed`, `pending_buttons`, `KIND`, `USAGE`, `NONE_PENDING`.
  Blocking (one `Mutex<Connection>` on `saengharness.db`): async callers use `spawn_blocking`.
- Tests: `crates/bot/tests/memory_ui.rs`, `crates/bot/tests/jobs.rs`
  `memory_hooks_apply_the_reply_markers` (pipeline),
  `a_due_memory_review_offers_the_button_and_injects_nothing`.
- Wiring: `lifecycle/wiring.rs` opens ONE `MemoryUi`, shared by `backends::Deps.memory`
  (`RunBackend::memory()`, default `None`) and `Commands.memory` (`None` = `!memory` falls through).
- Repo store rows: `ObservationRows` = observations of session `manual-content-<project>-saengharness`,
  type `discovery`, subtitle `Manual memory` (searchable; auto-captured rows never listed).
  Project = `repo_identity` key of the thread's `pending_repo.txt` (`project_of`).
- Turn hooks (`jobs.rs` `run_job`; design prompt-injections step 3 B, 2026-12-07): nothing is
  added to the prompt. At turn start `review_due` decides whether this turn's end card gets the
  "review memory" button: every `SAENGHARNESS_MEMORY_NUDGE_INTERVAL`-th owner message turn
  (`job.message == None` card/bot turns never). CLI backends count with
  `MemoryTurns::review_nudge` (reset when due and by a marker write); `harness*` backends count
  `memory_tool::turns_since_memory` over `<session dir>/main.json` (reset by a `memory` call or a
  pressed review). The button starts a Bot turn with `NUDGE` (CLI) or `memory_tool::NUDGE_BODY`
  (harness); a prompt holding `[Memory review]` is a review turn (`MemoryUi::review_turn`).
  Failed marker writes (`take_failures`) go in the same card's "fix markers" button. Goal-loop
  turns get no card ([owner-pressed](prompt-injections.md#owner-pressed-never-automatic)). After the run,
  before the transcript, `after_turn` (non-error result only): apply + strip markers, append
  notices `"

" + lines`. Transcript stores the hooked prompt and cleaned reply.
- `!memory` (`dispatch/commands.rs`): `list` (default) both stores, user first, numbered, head
  `usage_line`; off / unbound repo lines. `pending` posts the card. `approve|reject <id|all>`:
  one `✅`/`❌` line per record, none = `NONE_PENDING`. `approval on|off`: runtime switch
  (`MemoryTurns::set_approval`, lost on restart); `approval()` is the one resolver. `doctor`: health
  report (`MemoryUi::doctor_text` = `memory::doctor::report` + `render_doctor`; counts for the
  thread's project, checks, outcome rate; [memory-store](memory-store.md#doctor-and-fts-repair)).
  `forget <obs id>`: deletes one observation (`MemoryUi::forget_text` -> `forget::forget_observation`, one
  `common::store::write` transaction) only when its `project` is the thread's repo key; no repo bound,
  another repo's id or a missing id = refusal reply that never shows content; non-integer id = usage.
  `obs_files` cascade, `tool_uses.observation_id` SET NULL, FTS via `observations_ad`; no other table
  holds observation ids. INFO/ERROR `op=memory.forget.one id project deleted`. Owner only: the dispatcher
  hears only the configured owner (`Dispatcher::hears`). Else `USAGE`.
- Card: embed `💾 Memory รออนุมัติ (<n>)`, first `PENDING_CARD_MAX` (12) records + overflow line,
  footer `✅ เขียนจริง · ❌ ทิ้ง`, gold / dark grey when empty. Buttons ✅ Success / ❌ Danger
  per record, label = pending id, 5 per row. Custom ids `saengharness:memory:{ok|no}:<pending id>`.
- Click (`router/clicks.rs` `memory`, kind `memory_ui::KIND`, owner-gated by the router):
  resolve, repaint the card in place (`respond_edit`), a failure line posts as a normal message.
- Gotchas: approve/reject ignore the thread project (record carries `repo_key`). Live claude
  narration may show a marker line before the final reply strips it. Restart recovery
  (`recover_one`) does not apply markers. Pending ids are short: unknown id = `❌` line.

## Settings
| Key | Default | Range |
|---|---|---|
| `SAENGHARNESS_MEMORY_ENABLED` | true | |
| `SAENGHARNESS_MEMORY_USER_ENABLED` | true | |
| `SAENGHARNESS_MEMORY_CHAR_LIMIT` | 2200 | 200..100000 |
| `SAENGHARNESS_MEMORY_USER_CHAR_LIMIT` | 1375 | 200..100000 |
| `SAENGHARNESS_MEMORY_NUDGE_INTERVAL` | 10 (0 = off) | 0..1000 |
| `SAENGHARNESS_MEMORY_WRITE_APPROVAL` | false | |

## Notes
- DB rows, not files: no file lock, drift, BOM or unreadable-file paths; no worker spool.
- Pending record holds `repo_key` instead of a file path.
- Marker origin is `marker`; tool origin default `tool`.
- Failure feedback JSON is compact (`serde_json::to_string`).
- DB errors: WARN, then a failure `Outcome` (`Memory store error: ...`).
- Line split uses `str::lines`.
- Harness: in-process `memory` tool ([harness](harness.md#memory-tool)), origin `harness`,
  env from `MemoryUi::harness_env` (incl. `SAENGHARNESS_MEMORY_NUDGE_INTERVAL`). The harness
  hook (`memory_tool::review_nudge`) no longer adds the nudge: on a pressed review turn (prompt
  holds `NUDGE_TAG`) it appends only `NUDGE_GATE` and marks the turn a review turn.
- Recovered (post-restart) replies skip marker apply.
- Manual memory session id ends `-saengharness`.

## Log lines
- INFO `memory: write applied` path, count (row edits).
- INFO `memory: write staged` path, reason (origin).
- INFO `memory: pending write approved` outcome=ok; WARN `memory: pending write not approved` error.
- INFO `memory: pending write rejected` count; WARN `memory: pending reject failed` error.
- WARN `memory: read failed` error, path; WARN `memory: pending read failed` error;
  WARN `memory: write failed` error.
- WARN `memory: entry blocked from prompt` reason (finding ids), path.
- INFO `memory: write approval switched` outcome (bool).
- WARN `memory: marker write dropped` channel, reason; WARN `memory: marker write failed`
  channel, error; INFO `memory: marker writes applied` channel, count.
- INFO `memory: review nudge added` channel (CLI count due); INFO `op=memory_nudge.button
  outcome=offered|started|dropped|skipped`; WARN `memory: session history unreadable`
  (`op=memory_nudge.button`, harness count); harness turns: INFO `memory tool: review nudge
  added` on the harness stderr (pressed review turn).
- INFO `memory: pending resolved` count, outcome (approve|reject); WARN `memory: turn hook failed`
  job, error.
- INFO `cmd: memory` channel, arg; ERROR `cmd: memory failed`; WARN `router: memory click
  skipped` reason; ERROR `router: memory click task failed`.
- WARN `memory: failure marker line dropped` error, reason (failure not serializable, line left empty).
