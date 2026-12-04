# Child strike limit as config, guard line on the live card (owner 2026-11-29, answer A)

Status: built 2026-11-29 (W1 590df26, W2 b33aa1e, W3 7ef705d), approved by the owner with the scope extension below.

## As built
- W3 survey verdicts (scout, read-only): softened only the unchanged `write_todos` loop for a child
  (`run.rs`, `session_tools::TODO_LOOP_CHILD_STOP_AT` 12, `todo_loop_child_warning`; top level
  stays 6). Kept, each needs the stop: step budget (ends as a text answer, the final cap), stream
  give-up and fatal provider errors (the model cannot fix them), the bot watch kill (a hung
  process cannot read a message), `background::stop_all` (turn lifecycle), and the hard guard
  causes in G3. Already block + warn: `efficiency::LoopGuard`, the language rewrite.
- Live card line renders the tool as `'write_file'` (`live_progress::truncate_line` runs
  `fence_safe`, which turns backticks into `'`).
- `policy_guard::warning` re-reads `child_strikes()` instead of taking the ladder's `of` (same
  value within one process).

## Scope extension (owner, on approval)
- Owner: what does not need the child stopped is blocked, with a warning to the LLM, too.
- W3 (after W1 merges, same files): a scout lists every path that ends a child's turn on a guard
  or loop check (harness `run.rs`, `policy_guard`, `shell_guard`, `efficiency`, `tools/*`, and
  the bot's handling of a child). Each path gets a verdict: keep (real damage or no bound left:
  `quarantine`, `evasion`, `turn_end_repeat`, `soft_block_off`, step budget, stream give-up,
  owner gate at `strikes_before_owner`) or soften (refuse the call, warn, the turn goes on, a
  bound still caps it). The softened ones go to one coder with one test each.

## Goals
- G1 A role child (coder, reviewer, scout, writer) hit by a guard refusal keeps working in the
  same process: the call is blocked, the model gets the `guard_blocked` tool result, the turn goes
  on. Today that already holds for strike 1; strike 2 (`CHILD_STRIKES` 2) stops the child (exit 5,
  `Output::PolicyViolation`, see [agent-lessons](../agent-lessons.md) exit-5 entry).
- G2 Count-based stop only as a loop cap: `[orchestrator] child_strikes`, default 5 (1..=100).
- G3 The hard stops that guard against real damage stay as they are, at any strike:
  `quarantine` (restore failed), `evasion` (layer 4/5 catch of a target already refused this
  turn), `turn_end_repeat` (second turn-end catch), `soft_block_off` (`[orchestrator] soft_block =
  false`).
- G4 `send_message` to a child reads the same cap: refused only at `strikes >= child_strikes`.
- G5 The sub-agent live card shows one ⚠ line per guard block while the child runs.

## Non-Goals
- No change to the orchestrator's own limit (`[orchestrator] strikes_before_owner`, 3), its
  strike-reset rule, its gate card or its `stop_background` kill.
- No change to which writes are refused, to the role x class matrix or to `evasion` detection.
- No per-role cap (one value for every child role).
- No kill of a child at any point (there is none today either: a hard child stop is the child's
  own clean exit 5).

## Design

### Contract (both items read it)
- Config key `[orchestrator] child_strikes = 5` (`config.example.toml`, `keys::ORCHESTRATOR_CHILD_STRIKES`,
  read `settings.int(.., 1, 100)`).
- Env `SAENGHARNESS_POLICY_CHILD_STRIKES` = that number, set by the bot in
  `bot::harness::orchestrator_env` next to `SAENGHARNESS_POLICY_STRIKES`. The orchestrator harness
  passes it on to its children by plain env inheritance (`tools/agents.rs` spawn does not scrub
  `SAENGHARNESS_POLICY_*`; W1 confirms with file:line).
- Event `policy_violation` gains `of: u32` (the strike limit used by the ladder). Old readers
  ignore it; the bot reads it as optional.

### Harness (W1)
- `policy_guard`: `pub const CHILD_STRIKES_ENV = "SAENGHARNESS_POLICY_CHILD_STRIKES"`,
  `pub const CHILD_STRIKES_DEFAULT: u32 = 5`, `pub fn parse_child_strikes(Option<&str>) -> u32`
  (unset = 5, `n.clamp(1, 100)`, unparsable = 5 + one WARN, same shape as `parse_strikes`),
  `pub fn child_strikes() -> u32` (reads the env). `CHILD_STRIKES` const removed; every use reads
  `child_strikes()`.
- `strike_limit(role)`: child = `child_strikes()`. `ladder` unchanged (it already takes `of`).
- `warning` child form: `strike {strike} of {child_strikes()}`, closing sentence `Strike {N} ends
  this session: ...` with N = `child_strikes()`.
- `guard_blocked`'s `warning: "one more refusal this turn ends the turn"` keeps its rule
  (`strike + 1 >= of`), now at strike 4 of 5 by default.
- `policy_guard::event` + `events::Event::PolicyViolation`: new field `of`; `judge_refusal`
  (`run.rs`) passes the `of` it already computed.
- `tools/notebook.rs` `reuse_verdict`: `row.strikes >= policy_guard::child_strikes()` (was `>= 2`);
  its refusal text unchanged apart from the number.
- `assets/skills/role-orchestrator/SKILL.md` Brief step 5: "after a second strike" becomes "at the
  child strike limit (`[orchestrator] child_strikes`, 5 by default)".

### Bot (W2)
- `bot::harness`: `pub const POLICY_CHILD_STRIKES_ENV = "SAENGHARNESS_POLICY_CHILD_STRIKES"`;
  `orchestrator_env` adds it from `keys::ORCHESTRATOR_CHILD_STRIKES` (1..=100).
- `config.example.toml` `[orchestrator]`: `child_strikes = 5` with a one-line comment;
  `docs/config.md` row.
- Live card (`live_progress.rs` harness tail parser, the `match kind` loop ~line 685): a
  `policy_violation` event adds one line at `TOOL_WIDTH`:
  `t!(th: "⚠️ ถูกบล็อก `{tool}` {paths} ({classes}) · strike {strike}/{of}", en: "⚠️ blocked `{tool}` {paths} ({classes}) · strike {strike}/{of}")`;
  `/{of}` omitted when the event has no `of`; paths joined with `, `, cut like other tool
  previews. The same parser feeds the orchestrator's own card, so its blocks show too (wanted).

## Implementation plan
1. W1 harness (files: `crates/harness/src/policy_guard.rs`, `crates/harness/src/events.rs`,
   `crates/harness/src/run.rs` (the `event(..)` call only), `crates/harness/src/tools/notebook.rs`,
   `crates/harness/tests/policy_strikes.rs`, `crates/harness/tests/policy_guard.rs`,
   `crates/harness/tests/brief.rs` or `notebook.rs` tests, `assets/skills/role-orchestrator/SKILL.md`,
   `docs/orchestrator.md`, `docs/harness.md`). Tests:
   - `parse_child_strikes`: unset 5, `"3"` 3, `"0"` 1, `"500"` 100, `"x"` 5.
   - ladder for a child role with `of = 5`: strike 2 = `Soft`, strike 5 = `Hard("strike_limit")`,
     strike 1 quarantined = `Hard("quarantine")`, strike 1 layer 4 seen = `Hard("evasion")`.
   - warning child form says `strike 1 of 5` (update the existing `strike 1 of 2` assertion).
   - `brief_check` / `send_message`: a child row at strikes 2 is accepted, at 5 refused (limit 5).
   - event JSON carries `of`.
2. W2 bot (files: `crates/bot/src/harness.rs`, `crates/bot/src/live_progress.rs`,
   `crates/bot/tests/backends.rs`, `crates/bot/tests/live_progress*.rs` or the module's tests,
   `config.example.toml`, `docs/config.md`, `docs/progress.md`). Tests:
   - `orchestrator_env` lists `SAENGHARNESS_POLICY_CHILD_STRIKES` = `5` by default and the config
     value when set (extend the env list test at `tests/backends.rs` ~345).
   - harness tail with a `policy_violation` event renders the ⚠ line (en and th), with and
     without `of`.
3. Orchestrator after both merge: `docs/designs/anvil-soft-block-and-approval.md`
   amendment line, `docs/agent-lessons.md` exit-5 entry corrected (limit now config, default 5),
   `TODO.md` ticks.

W1 and W2 run in parallel: disjoint files, joined only by the Contract above.

## Verification
- `cargo test -p harness --test all policy_strikes::`
- `cargo test -p harness --test all policy_guard::`
- `cargo test -p harness --test all brief::` and `notebook::`
- `cargo test -p bot --test all backends::`
- `cargo test -p bot --lib live_progress` (or the test file the parser tests live in)
- `cargo xtask gate --only check-config`

## Risks
- A child that keeps hitting different out-of-scope targets now runs up to 5 refusals before it
  stops (more tokens per bad child). Cap is the config key; `soft_block = false` still stops at
  the first refusal.
- A child resumed by `send_message` keeps its strike count across turns (count = its
  `violations.jsonl` lines, unchanged); at the cap it is refused as today.
