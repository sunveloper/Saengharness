# Manual compact: auto off for owner turns, `!compact` + compact button for Gemini and Anvil

Owner 2026-12-10. Status: done 2026-12-10 (revision 2 approved: owner picked recommendations 1-6
and the deterministic Anvil compact for the button). Outcome at the end.

## Goals
- G1 Gemini (`agy`): the automatic `/compact` before an owner-typed turn is off by default; new
  bool `AGY_AUTO_COMPACT` (default `false`). `true` = today's behavior unchanged.
- G2 Anvil: the automatic between-turn rollover (handoff summary + seeded new session at
  `[anvil] rollover_tokens`) is off by default for owner-typed turns; new bool
  `[anvil] auto_rollover` (`ANVIL_AUTO_ROLLOVER`, default `false`), separate from G1.
- G3 Unattended turns keep today's automatic path whatever G1/G2 say: a turn whose
  `TurnKind != Owner` (goal loop, `!auto` chain, `!work`, scheduler, cards; see
  `dispatch.rs::TurnKind`) nobody is there to press a button.
- G4 Hard ceiling with auto off: when the stored size reaches `2 x` the threshold (or the
  threshold is unknown and size >= 90% of the window), the turn compacts first as the auto path
  would; log `reason=hard_ceiling`. Not configurable (YAGNI); constant `HARD_CEILING_FACTOR = 2`.
- G5 Both backends: `!compact` compacts now; a compact button at turn end arms a compact that
  runs before the next prompt.
  - Gemini compact = send `/compact` on the saved ACP session (today's auto step).
  - Anvil compact = the deterministic `saengharness harness compact` of today's `!compact` (no
    model call), not the rollover.
- G6 Button hygiene: posted once per threshold crossing, again only after the size grew another
  20% of the threshold; a second click on an armed button disarms it.

## Non-Goals
- The harness's own mid-run compaction (context limit, cache expiry inside `saengharness harness`)
  stays.
- The Anvil rollover code stays (still used by auto on, unattended turns and the hard ceiling).
- Other backends get neither `!compact` nor a button.
- `AGY_CLEAR_ON_GOAL_DONE` unchanged.

## Design
### Shared: the offer decision (`crates/bot/src/compact_offer.rs`, new)
- Pure functions, unit-tested:
  - `mode(auto: bool, kind: TurnKind, prefix: Option<i64>, threshold: i64, window: Option<i64>,
    armed: bool) -> Pre` with `Pre::{None, Auto, Armed, HardCeiling}`: which pre-prompt step this
    turn runs. Order: `armed` -> `Armed`; `auto || kind != Owner` and threshold hit -> `Auto`;
    hard ceiling hit -> `HardCeiling`; else `None`.
  - `offer(auto: bool, prefix, threshold, armed, last_offered: Option<i64>) -> bool`: post the
    button when auto is off, not armed, the threshold is hit, and `last_offered` is `None` or
    `prefix >= last_offered + threshold / 5`.
- State per session dir: `compact_offer.json` `{armed: bool, last_offered: Option<i64>}`
  (atomic write like `save_agy_state`). Cleared (`armed=false, last_offered=None`) after any
  compact / rollover / `!clear` of that session.
- Turn kind reaches the backend: `Backends::run` has no kind today. Add it through the existing
  per-job record the jobs side already writes for the turn (pick the smallest seam; if none fits,
  a `kind` arg on `RunBackend::run` with the default `Owner`). The coder states the seam chosen.

### Gemini (`crates/bot/src/agy.rs`, `crates/bot/src/backends/agy_turn.rs`)
- `AgySettings.auto_compact` reads `keys::AGY_AUTO_COMPACT`.
- `rollover_decision` calls `compact_offer::mode`. `Auto`/`HardCeiling`/`Armed` = today's compact
  step (and, for `Auto` only, today's "not advertised" clear and "2nd failure" clear). `None` =
  nothing; log `op=agy.rollover event=decision action=none reason=auto_off` with turns/tokens.
  `AGY_ROLLOVER_TURNS` counts toward the threshold as today.
- Factor today's `/compact` step (prompt, usage add, state reset) into one function used by the
  pre-prompt path and by `!compact`.
- `Backends::agy_compact_session(channel) -> String` (blocking, caller holds the turn lock): no
  saved session -> `ℹ️ เธรดนี้ยังไม่มี session ของ Gemini ให้ compact` / `This thread has no Gemini
  session to compact yet`; `compact` known not advertised -> reply naming `!clear`; else spawn ACP
  as `acp_turn` does, run the shared step, reply `🗜️ compact แล้ว: ~{before} → ~{after} tokens`
  (unknown side `?`); failure -> ERROR log, `❌ compact ไม่สำเร็จ: <error>`, no clear.

### Anvil (`crates/bot/src/backends/harness_turn.rs`)
- `ANVIL_AUTO_ROLLOVER` read beside `ROLLOVER_TOKENS_KEY`. Turn start (`!ping && resumable`):
  `compact_offer::mode(...)`:
  - `Auto` -> today's rollover.
  - `HardCeiling` -> today's rollover (the safe path when the history is far past the threshold).
  - `Armed` -> today's `compact_session` body (deterministic compact) before the prompt; its reply
    line goes in front of the turn's reply via `with_rollover_notice`. Failure: WARN, prompt still
    runs, state cleared (one attempt per click).
  - `None` -> nothing; log `harness: rollover skipped reason=auto_off`.

### Turn end and button (`crates/bot/src/jobs.rs` turn end, `crates/bot/src/router.rs`)
- After a done owner turn on `anvil` or `agy`: read the session's size and the offer state, call
  `compact_offer::offer`; true -> post one button `🗜️ Compact` (custom id
  `saengharness:compact:arm`) in the turn-end row the post-turn buttons use (beside
  `saengharness:feedback:ask`), store `last_offered = prefix`.
- Click toggles `armed` and edits the message: armed -> `🗜️ จะ compact ก่อน prompt ถัดไป` /
  `Will compact before the next prompt`, button label `↩️ ยกเลิก` / `Cancel`; disarmed -> the
  original button back. INFO `op=compact.button outcome=armed|disarmed channel`; unknown channel or
  write error -> ERROR, ack.
- Labels via `t!`.

### `!compact` (`crates/bot/src/dispatch/commands.rs`)
- Allowed backends `anvil` and `agy`; `RunBackend::compact_session` dispatches on the channel's
  backend. Other backends: `ℹ️ `!compact` ใช้ได้เฉพาะเธรดที่ใช้ `{Anvil}` หรือ `{Gemini}` (เธรดนี้ใช้
  `{now}`)`. The running-turn refusal stays. A successful `!compact` clears the offer state.

### Config (`config.example.toml`, keys via `keys::`)
```toml
AGY_AUTO_COMPACT = false
[anvil]
auto_rollover = false
```

## Implementation plan
- W1 shared + Gemini: `crates/bot/src/compact_offer.rs` (new, `lib.rs` registration), turn-kind
  seam, `agy.rs`, `backends/agy_turn.rs`, the `compact_session` dispatch, `dispatch/commands.rs`,
  `config.example.toml`. Tests: `compact_offer` unit tests (every `mode` branch, `offer`
  re-arm at +20%), `crates/bot/tests/backends.rs` (owner turn auto off = no `/compact`; loop turn
  = `/compact`; hard ceiling; armed; existing `agy_rollover_*` with `AGY_AUTO_COMPACT=true`),
  `crates/bot/tests/commands.rs` (agy allowed, others refused). Docs `docs/agy.md#session-rollover`,
  `docs/dispatch.md` `!compact`, `docs/config.md`.
- W2 Anvil + button: `backends/harness_turn.rs`, `jobs.rs` turn end, `router.rs`,
  `config.example.toml`. Tests `crates/bot/tests/harness_rollover.rs` (owner turn auto off = no
  handoff; loop turn = rollover; hard ceiling = rollover; armed = deterministic compact then the
  prompt, state cleared), router click toggle test. Docs `docs/runner.md`, `docs/harness.md`
  (Rollover vs compaction), `docs/config.md`, `docs/dispatch.md`.
- Existing tests and smoke files relying on auto rollover set the new key to `true`
  (`tests/smoke_harness_rollover*.rs`).

## Verification
- `cargo test -p bot --test all compact_offer`
- `cargo test -p bot --test all backends::agy`
- `cargo test -p bot --test all commands::compact`
- `cargo test -p bot --test all harness_rollover::`
- `cargo xtask gate --only check-config`
- Unverified until a live build: the button click in a real client.

## Outcome
- W1 `bcd73f9` (compact_offer, Gemini, `!compact` on agy), W2 `35b2ced` (Anvil, button). Drift
  review: pass.
- Filtered runs at the drift review: `harness_rollover::` + `compact_offer` + `backends::agy` +
  `commands::compact` all 0 failed (41 passed in the last combined run). `cargo check -p
  saengharness --tests` clean (smoke files compile; smoke not run). Full suite not run.
- Turn-kind seam: the job's pending marker (`pending.kind(job_id)`, the `watch_limits` seam); no
  marker / empty job id = Owner.
- Deviations: the button is its own small card (`compact_button.rs`), not in the feedback row
  (that card exists only after a verified turn); `compact_offer::mode`/`offer` take a `reached`
  flag (the backend's own trigger, turns or tokens) and `window`.
- No router click test: the toggle text is a tested pure function; the click itself is unverified
  until a real client presses it.
