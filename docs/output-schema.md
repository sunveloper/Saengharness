# Output schema (`SAENGHARNESS_OUTPUT`, t3-3)

Owner 2026-11-22. A per-thread schema makes every turn's final answer end with one
machine-readable data line; the bot validates it, stores it and shows it on the job card.

## Where
- `crates/bot/src/output_schema.rs`: `MARKER = "SAENGHARNESS_OUTPUT"`, `Ty` (string|number|
  boolean|array|object|any), `Spec {ty, nullable}`, `Schema = BTreeMap<String, Spec>`, fns
  `parse_schema`, `store_schema`, `clear_schema`, `load_schema`, `schema_value`, `block`,
  `expected_form`, `marker_line`, `validate`, `take`, `strip`, `post_turn` (→ `PostTurn`),
  `card_line`, `drop_last_output`, `goal_output_block`; paths
  `schema_path` / `last_output_path`.
- Command: `crates/bot/src/dispatch/commands.rs` `Dispatcher::output_schema`; chain entry
  `("!output-schema", Rule::Args)` in `dispatch.rs::COMMANDS`.
- Turn wiring: `jobs.rs` — the prompt block rides every turn (after the multi-item inject,
  before tree watch); the reply goes through `post_turn` in `spawn_blocking` (2026-11-23: all
  schema/file work off the async thread; a task failure WARNs `output-schema: post-turn task
  failed` and the reply passes unvalidated) after `untag_markers`, before the goal-marker step; the card line rides `jobs/summary.rs::Summary.output_keys`.
- Goal wiring: `jobs.rs` `advance_goal` — the goal-loop chained prompt appends
  `goal_output_block`.
- Tests: `output_schema::tests` (lib), `crates/bot/tests/jobs.rs`
  (`an_output_schema_rides_the_prompt_...`, `a_missing_or_wrong_typed_output_line_...`,
  `a_goal_loop_prompt_carries_the_last_validated_output`,
  `a_bad_gate_and_a_bad_output_line_in_one_turn_are_both_fed_back`,
  `a_rejected_output_line_drops_the_older_last_output`), `tests/job_summary.rs`.
- Smoke S11.214: root `tests/smoke_output_schema.rs`. Run:
  `cargo test --test all smoke_output_schema:: -- --ignored --nocapture`.

## The two files
Both under `<session-dir>/output_schema.json`'s dir (`session::SessionStore::dir(channel)`):
- `output_schema.json` — pretty JSON object, key → type; written by `!output-schema`, removed
  by `!output-schema clear`. Unreadable file = WARN + treated as no schema.
- `last_output.json` — the last turn's validated `data` object, compact JSON; overwritten on
  every valid turn, REMOVED on a rejected turn (`drop_last_output`, 2026-11-23: an older turn's
  values must never pass as the last turn's). `!output-schema clear` leaves it, but
  `goal_output_block` ignores it while no schema is set.

## Command
`!output-schema <json>` in a thread: validate + store + confirm (reply shows the compact
schema JSON). `!output-schema clear` removes (says so when there was none). `!output-schema`
alone shows the stored schema or a set hint. Invalid input = one-line refusal with the
problem and the accepted shape, nothing stored (WARN/INFO logged). Blocking file work runs in
`spawn_blocking`; a task failure answers with an error line (WARN logged).

## Schema rules
Flat object, 1..=32 keys, each value one of the six type literals, optionally suffixed `?` =
also takes `null` (`"pr": "number?"`; 2026-11-23; `any?` refused, `any` already takes null);
values that are not type strings refused. The block renders a nullable key as
`- "pr": number? (or null)`, `expected_form` as `"pr": number?`. Stored ordered by key (BTreeMap) so the block is stable.

## Prompt block
Injected iff a schema loads (every turn while it is set), joined after the prompt like the
other injected blocks:
`[Structured output — this turn must end with a machine-readable data line]` — end the final
answer with exactly one line, nothing after it: `SAENGHARNESS_OUTPUT {"data": {...}}`, data has
exactly the schema keys with the named JSON types. English only.

## Reply validation (post-turn, jobs.rs)
- Error results pass through untouched.
- A marker line STARTS with the marker (any case), after leading spaces and markdown wrappers
  `` ` `` `*` `>` `-` (2026-11-23; was: any line containing it, so prose naming the marker was
  read and stripped). The LAST marker line is read; `data` must be an object with
  exactly the schema's keys and matching types (`any` takes anything; first problem named).
- Success: the validated JSON is written to `last_output.json`, every marker line (same rule; prose naming the marker stays) is stripped
  from what Discord shows, INFO `output-schema: stored`, and the job card gains
  `📤 <n> keys` (`card_line`; owner-visible, emoji + numbers so no `t!` needed). A write
  failure keeps the reply intact (WARN `output-schema: last_output not written`).
- Missing or invalid: `last_output.json` removed, nothing stripped; `(last marker line, or the
  reply's last non-empty line, expected_form(schema))` is APPENDED (never overwrites a bad
  gate/preference/goal line queued the same turn) to the existing marker-feedback
  infrastructure and shown once at the top of the next turn's prompt (`- got:` / `expected:`,
  [marker feedback](harness.md#marker-feedback)). `expected_form` renders the exact line form
  with plain quotes (the `GATE_FORM` convention). INFO `output-schema: marker rejected`.

## Goal wiring
`advance_goal` (the goal loop chaining a next turn) appends
`goal_output_block(<session-dir>)` to the chained prompt when a schema is set and
`last_output.json` exists and is non-empty (it exists only after a valid last turn):
`Validated structured output of the last turn (last_output.json): <json>` — so the acceptance
evaluation reads the measured values verbatim. No file = no block.

## Not done / skipped
- `!output-schema` has no dashboard/select surface; the thread command is the only writer.
- `last_output.json` is not deleted by `!output-schema clear`; the goal block skips it without a
  schema.
- Schema + output files live per session dir, so they die with `!clear` like the rest of it.
