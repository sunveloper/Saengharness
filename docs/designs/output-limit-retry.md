# Design — one continuation for an output-limit step, and a stop for a brief-less `agent` loop

Status: revised 2026-12-03 (owner gates: missing-brief stop, Part B; valid-call example in every
tool-format error, Part C). Proposed 2026-12-02. Owner report: thread `TH29`, sub-agent `coder-2`
died with `Agent run error: The model ended after reasoning without producing a response.`

## Evidence (measured 2026-12-02)

- `sessions/TH29/agents/coder-2/agent.json`: profile `agy_neon`, effort `high`.
- `events.jsonl`: one `tool_call`/`tool_result` pair, then
  `{"type":"error","message":"The response hit its output token limit while still reasoning, …","source":"output-limit"}`
  and `{"type":"error","message":"Agent run error: The model ended after reasoning without producing a response. …"}`,
  `agent_exit` code 4.
- Mechanism: `common::llm::recovery::classify_stream_end` maps `FinishReason::Length` and a
  reasoning-only stop to `RecoverySource::OutputLimit`; `OutputLimit::is_retryable(true)` is
  `false`, so `harness::run` (recovery block, `is_retryable(GUARDS_ENABLED) || streak >=
  MAX_RECOVERIES`) ends the run on the first occurrence.
- The `OUTPUT_LIMIT` / `REASONING_ONLY` texts are written as a continuation ("Redo this step
  thinking much more briefly…", "Continue this step…"), i.e. they were meant to be sent back,
  but no code path sends them while the guards are on.
- The budget itself is not ours to raise: the provider cap is 16384 output tokens and thinking
  counts against it.

## Goals

- A step that ends with no text and no tool call gets exactly **one** continuation attempt with
  the existing nudge, then behaves exactly as today.
- `RepeatGuard`, `ReasoningRunaway` and `Timeout` stay final while the guards are on.

## Non-Goals

- No `agy`/Gemini provider change: a separate thread removes that backend
  (`crates/bot/src/agy_api/**`, `backend_taxonomy.rs`, the `[profile_agy*]` sections,
  `docs/agy*.md`). This design touches none of them.
- No output-cap raise, no provider auto-switch, no change to the guards' detection.

## Design

One rule, one home: `crates/common/src/llm/recovery.rs`.

```rust
/// Attempts a source gets before the run gives up (guards off = today's unlimited loop).
pub fn retry_cap(self, guards_enabled: bool) -> u32 {
    if !guards_enabled { return u32::MAX; }
    match self {
        Self::RepeatGuard | Self::ReasoningRunaway | Self::Timeout => 0,
        Self::OutputLimit => 1,          // MAX_OUTPUT_LIMIT_RECOVERIES
        Self::StreamInterrupted | Self::ProviderError => MAX_RECOVERIES, // 3
    }
}
pub fn is_retryable(self, guards_enabled: bool) -> bool { self.retry_cap(guards_enabled) > 0 }
```

- `MAX_RECOVERIES` (3) moves from `crates/harness/src/run.rs` to `recovery.rs` so the cap and
  the predicate cannot disagree; `run.rs` re-exports the name it already uses.
- `run.rs` counts the attempt per source (`output_limit_streak`), so an output-limit retry is not
  charged to the stream-interruption streak and vice versa; the existing streak keeps the 3.
- After the cap the run ends with the same user text (`give_up()`), and `give_up_log` now words
  the output-limit give-up as "Giving up after 1 stream recoveries" instead of "never retried
  in-process". The retried attempt logs WARN `Stream recovery: continuing the step` with
  `source=output-limit`, `streak=1`.
- Cost: at most one extra step (<= the provider's 16384 output tokens) per output-limit event.

## Implementation plan

1. `crates/common/src/llm/recovery.rs`: add `MAX_OUTPUT_LIMIT_RECOVERIES` (1) and `MAX_RECOVERIES`
   (3) plus `retry_cap`; `is_retryable` delegates. Tests in the file's `mod tests`:
   `guard_sources_are_final_only_with_guards_on` moves `OutputLimit` to the retryable-once arm,
   new `an_output_limit_gets_one_continuation_and_guards_stay_final`.
   Verify: `cargo test -p common recovery`.
2. `crates/harness/src/run.rs`: recovery block uses the per-source cap; the give-up branch keeps
   its log levels. Verify: `cargo test -p harness --test all agent_loop`.
3. New tests in `crates/harness/tests/agent_loop.rs`, modeled on
   `interrupted_stream_recovers_then_continues`:
   `a_reasoning_only_stream_recovers_once` (fake provider: reasoning-only stop, then `DONE`;
   asserts answer `DONE`, one `error` event `source: "output-limit"`, 2 requests) and
   `a_second_reasoning_only_stream_gives_up` (two reasoning-only stops; asserts the run error
   carries the output-limit sentence, 2 requests). Verify: same command as step 2.
4. Docs: `docs/llm.md` (`is_retryable` line + "guard trips are final" line), `docs/harness.md`
   (the recovery list around line 94), `docs/agent-lessons.md` (symptom, root cause, fix).

Verification for the whole change: `cargo test -p common recovery`,
`cargo test -p harness --test all agent_loop`.

## Risks

- A model that always burns its budget reasoning now costs one extra step before failing; the cap
  of 1 bounds it.
- `crates/common/tests/llm_stream.rs` asserts a guard trip is not retryable (`RepeatGuard` only),
  so it stays green; any other pin on the "never retried" wording is found by the two verify
  commands above (`grep is_retryable` over `docs/` and `crates/`).

## Part B — stop a brief-less `agent` loop (owner gate 2026-12-03)

### Evidence (measured 2026-12-03)

- Thread `TH34`, job `b76f4546`, orchestrator on `opencode_glm53flash`:
  `traces/job_b76f4546.jsonl` holds 10 `agent` calls answered with `Invalid parameters for agent:
  - prompt: ... (or send `brief`); received keys: [agent, cwd, description]`; zero
  `op=llm.stream.delta_dropped` WARN for that pid, so the model omits `brief` (triage item 29 H1).
- The loop guard (`efficiency.rs` `LoopGuard::before`) never fired: the `description` text varied
  between calls ("Fix 3 Sonar issues bulk service" / "... in bulk service"), so the calls were not
  identical. The run burned 38 calls and 2.5M input tokens, then ended on the output-limit stop.
- The missing-task text is built in `tools/agents.rs` (~1358, `(false, None)` arm); the invalid
  call reaches `run.rs` `Dispatch::Invalid` (~1722), which already counts it in
  `TurnLedger::note_agent_invalid` (all `agent` failures, not consecutive missing-task ones).

### Goals

- More than 3 consecutive `agent` / `send_message` calls without a task (`prompt`/`message` and
  `brief` both absent) end the run: the 4th such call is not answered; the run ends with one clear
  error the owner reads in Discord.
- Any other call in between (a different tool, or an `agent` call that carries a task, valid or
  not for other reasons) resets the streak.

### Non-Goals

- No change to the missing-task error text the model gets on calls 1-3.
- No change to the identical-call loop guard or to `AGENT_FAILS_GAP` routing.

### Design

- `crates/harness/src/tools/agents.rs`: expose `pub fn missing_task(input: &Value) -> bool` (no
  task key and no `brief`; same keys the `(false, None)` arm tests), so `run.rs` does not
  pattern-match error text.
- `crates/harness/src/run.rs`: `pub const MISSING_TASK_STOP: u32 = 3;` and a per-run counter
  `missing_task_streak`. In the dispatch loop, before dispatching a call: if the tool is `agent`
  or `send_message` and `missing_task(&input)`, increment; else reset to 0. When the counter
  exceeds `MISSING_TASK_STOP`, log ERROR `op=agent.missing_task_stop` with `{tool, streak,
  received_keys, next: "run ends with the error"}` and break with
  `Output::Error { message: "Agent run error: stopped after {n} `{tool}` calls in a row without a
  task (`brief` or `prompt`/`message` missing; received keys: [..]). Send the full brief in one call." }`.
  The bot shows it as `⚠️ Anvil error: ...` (existing `parse_reply` error path).
- A `send_message` without a non-null `to` is not counted: its error is the missing target, not
  the missing task (implementation note, drift review 2026-12-03).
- Placement: the check runs where the call's parsed input is known and before `dispatch`, so the
  stopping call costs no tool work; the earlier 3 calls keep today's error result.

### Implementation plan (Part B)

5. `crates/harness/src/tools/agents.rs`: `missing_task(input)`; reuse it in the `(false, None)`
   arm's condition only if that keeps the code smaller. Unit test in
   `crates/harness/tests/tools_agents.rs`: `{agent, cwd, description}` is missing; with `brief` or
   `prompt` it is not.
6. `crates/harness/src/run.rs`: counter + stop. Test in `crates/harness/tests/agent_loop.rs`
   (fake provider): 4 brief-less `agent` calls end the run with the stop error and 4 model requests;
   3 brief-less calls then a `read_files` call then 3 more do not stop (streak reset).
   Verify: `cargo test -p harness --test all missing_task`.
7. Docs: `docs/orchestrator.md` (delegation failures), `docs/harness.md` (run end causes),
   `docs/llm-feedback-triage.md` item 29 (#1 mitigated by the stop).

Verification for Part B: `cargo test -p harness --test all missing_task`.

## Part C — a valid-call example in every tool-format error (owner gate 2026-12-03)

### Evidence (measured 2026-12-03)

- The missing-task error (`tools/agents.rs:1311`, `invalid("agent", &issues, None)`) names the
  missing key and the received keys but shows no valid call; the brief shape lives only in the
  schema description (`agents.rs:1404`). Job `b76f4546` repeated the same wrong shape 10 times.
- Every other format error is the same: `run.rs` `Dispatch::Invalid` (~846-860 string/JSON parse
  failures, ~925 `ToolError::Invalid` incl. `unrecognized_keys`) tells the model what is wrong,
  never what right looks like.

### Goals

- Owner 2026-12-03: every tool the LLM calls (built-in and host tools) answers a format error with
  one compact example of a valid call (`Example of a valid call: {json}`).
- `agent` and `send_message` missing-task errors show a full role-child call with a `brief`.
- Token cost only on the error path: no schema or system-prompt growth.

### Non-Goals

- No example for an unknown or not-offered tool (`Tool ... is not currently available`,
  `[BLOCKED] tools:`): there is no schema to show; the policy text stays as is.
- No example for JSON cut off by the output cap (`capped` arm ~846): the fix there is smaller
  calls, an example adds tokens to an already capped reply.
- No example on policy refusals (`Dispatch::Refused`) or tool runtime failures: the format was right.

### Design

- `crates/harness/src/tools/mod.rs`:
  - `Tool::example(&self) -> Option<Value>` default `None`: a hand-written valid input for tools
    whose schema alone misleads (optional-but-required keys such as `brief`).
  - `pub fn example_from_schema(schema: &Value) -> Value`: every `required` property, recursively;
    `enum` takes its first value, `string` `"..."`, `integer`/`number` `1`, `boolean` `true`,
    `array` one item built from `items`, `object` recursed; `anyOf`/`oneOf` take the first branch.
    Optional keys are left out so the example stays short.
  - `pub fn example_hint(tool: &dyn Tool) -> String`: `Example of a valid call: <compact json>`
    from `example()` else `example_from_schema(def().parameters)`; capped at 600 chars (cut
    falls back to the schema-derived form).
- `crates/harness/src/run.rs`: the non-capped parse arms (~852, ~860) and the
  `ToolError::Invalid` arm (~925) append `

{example_hint(tool)}` once. One place per arm, no
  per-tool code in `run.rs`.
- `crates/harness/src/tools/agents.rs`: `example()` for `agent` returns
  `{"agent":"coder","cwd":"new","description":"Fix parser","brief":{"work_item":"W1","kind":"new","goal":"...","files":{"read":["src/**"],"write":["src/a.rs"]},"acceptance":[{"id":"A1","criterion":"...","verify":"cargo test -p x a"}],"report":{"required":["status","acceptance","evidence"]}}}`
  when the run has a role (orchestrator), and the prompt form
  `{"description":"...","prompt":"whole task"}` otherwise; `send_message` gets the matching
  `{"to":"coder-1","brief":{...kind "revision"...}}` / `{"to":"agent-1","message":"..."}`.
  The missing-task arm keeps its text; the example arrives through the `run.rs` append (no double).
- Host tools (`host_tools.rs`) get the schema-derived example for free (default `None`).

### Implementation plan (Part C)

8. `tools/mod.rs`: `Tool::example`, `example_from_schema`, `example_hint`. Unit tests in the
   file's existing `#[cfg(test)] mod tests` (where the `unrecognized_keys` tests live, ~420):
   `example_from_schema_keeps_required_keys_only` (nested object, enum, array, anyOf) and
   `example_hint_is_capped`. Verify: `cargo test -p harness --lib example_`.
9. `run.rs` appends the hint in the three arms. Test in `crates/harness/tests/agent_loop.rs`
   (fake provider): a `read_files` call with an unknown key gets a tool result containing
   `Example of a valid call:` and `"paths"`; a capped cut-off call does not.
   Verify: `cargo test -p harness --test all example_`.
10. `agents.rs` `example()` for `agent` and `send_message`. Test in
   `crates/harness/tests/tools_agents.rs`: `example_` tests that the orchestrator form carries
   `brief.work_item` and passes the tool's own brief validation (the example must stay valid when
   the brief schema changes), and the plain form carries `prompt`.
   Verify: `cargo test -p harness --test all tools_agents::example_`.
11. Docs: `docs/harness.md` (tool error format: the example line), `docs/orchestrator.md`
   (delegation failures: the example brief), `docs/llm-feedback-triage.md` item 29 (#1: example
   added).

Verification for Part C: `cargo test -p harness --lib example_`,
`cargo test -p harness --test all example_`.

### Risks (Part C)

- An example that drifts from validation teaches the wrong shape: step 10 runs the agent example
  through the real brief validation; schema-derived examples follow the schema by construction.
- Extra tokens per format error (<= 600 chars); bounded by the Part B stop and the loop guard.
- Work split: Parts A, B and C all touch `run.rs`; B and C touch `agents.rs`: one coder item, or
  serialized items.
