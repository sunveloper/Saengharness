# Manual compact: auto off by default, `!compact` for Gemini, compact button for Anvil

Owner 2026-12-10. Status: proposed.

## Goals
- G1 Gemini (`agy`): the automatic `/compact` before a turn is off by default; new bool
  `AGY_AUTO_COMPACT` (default `false`). `true` = today's behavior unchanged.
- G2 Gemini: `!compact` in a Gemini thread runs the old compaction now: open the saved ACP session,
  send `/compact` (timeout `AGY_COMPACT_TIMEOUT_MS`), reset `agy_rollover.json` the way the auto
  path does, reply with the result.
- G3 Anvil: the automatic rollover between turns (handoff summary + seeded new session when the
  stored size reaches `[anvil] rollover_tokens`) is off by default; new bool
  `[anvil] auto_rollover` (`ANVIL_AUTO_ROLLOVER`, default `false`), separate from G1's key.
  `true` = today's behavior unchanged.
- G4 Anvil, auto off: at the end of a turn whose stored size passes the same
  `should_rollover` check, the bot posts a compact button. A click does not compact; it arms the
  thread. The next owner prompt runs the rollover first (the same code as the auto path), then the
  prompt.

## Non-Goals
- The harness's own mid-run compaction (context limit, cache expiry inside `saengharness harness`)
  stays: it keeps a running turn inside the window; this design only changes the between-turn step.
- Anvil `!compact` (deterministic `harness compact`, owner 2026-11-23) is unchanged.
- No compact button for Gemini; no `!compact` for other backends (refusal text names Anvil and
  Gemini).
- `AGY_CLEAR_ON_GOAL_DONE` unchanged.

## Design
### Gemini (`crates/bot/src/backends/agy_turn.rs`, `crates/bot/src/agy.rs`)
- `AgySettings.auto_compact` reads `keys::AGY_AUTO_COMPACT`. `rollover_decision`: when it is off,
  return `None` and log `op=agy.rollover event=decision action=none reason=auto_off` (turns and
  tokens still logged). No auto clear either (the "compact not advertised" and "2nd failure"
  clears belong to the auto path).
- New `Backends::agy_compact_session(channel) -> String` (blocking, caller holds the turn lock):
  - no saved session (`acp::read_session` None): `ℹ️ เธรดนี้ยังไม่มี session ของ Gemini ให้ compact`
    / `This thread has no Gemini session to compact yet`; nothing spawned.
  - `compact` known not advertised (`AgyExtra.commands` without it): reply that the session has no
    compact command, suggest `!clear`; nothing spawned.
  - else spawn ACP like `acp_turn` (same launch, pick, handshake watchdog), `open_session(saved)`,
    `client.prompt(id, "/compact", compact_timeout)`. Success: state reset exactly as the auto path
    (`turn_base 0`, `prefix_tokens` = the compact turn's `used`, `compact_failures 0`), usage
    recorded as a usage row the same way the auto path adds it, reply
    `🗜️ compact แล้ว: ~{before} → ~{after} tokens` (unknown side shown as `?`).
    Failure / timeout / `failure`: ERROR log with session, error, `next=session untouched`; reply
    `❌ compact ไม่สำเร็จ: <error>`; no clear.
  - Factor the shared part of the auto path (prompt `/compact`, reset state) into one function both
    callers use.
- `RunBackend::compact_session` / `Backends::compact_session` dispatch on the channel backend:
  `anvil` = today's harness compact, `agy` = `agy_compact_session`.
- `dispatch/commands.rs::compact`: allowed backends `anvil` and `agy`; others get
  `ℹ️ `!compact` ใช้ได้เฉพาะเธรดที่ใช้ `{Anvil}` หรือ `{Gemini}` (เธรดนี้ใช้ `{now}`)`. The running-turn
  refusal is unchanged.

### Anvil (`crates/bot/src/backends/harness_turn.rs`, jobs turn end, router)
- `ANVIL_AUTO_ROLLOVER` read beside `ROLLOVER_TOKENS_KEY`. Turn start, `!ping && resumable`:
  - auto on: today's code.
  - auto off: run the rollover only when the thread is armed (file
    `<session dir>/compact_armed` exists); the threshold check is skipped then (the owner asked).
    Delete the file once the rollover ran or failed (one attempt per click; a cap deferral keeps
    it). Not armed: no rollover; log `harness: rollover skipped reason=auto_off due=<bool>`.
- Turn end (Anvil, auto off, not a ping): after the size is saved, if
  `should_rollover(0, prefix, false, limits)` hits with the same limits as turn start, the turn
  reply gets one button `🗜️ Compact` / `🗜️ Compact` (custom id `saengharness:compact:arm`) in the
  turn-end component row the post-turn buttons use (`post_turn.rs`, router dispatch beside
  `saengharness:feedback:ask`). Not posted when already armed. The decision is a pure
  function `compact_offer(auto, prefix, limits, armed) -> bool` with a test.
- Click (`router.rs`): writes `compact_armed` for that channel's session dir, edits the button
  message to `🗜️ จะ compact ก่อน prompt ถัดไป` / `Will compact before the next prompt`, buttons
  gone; INFO `op=compact.button outcome=armed channel`. Unknown channel / write error: ERROR, ack.
- The rollover notice the auto path adds to the reply (`with_rollover_notice`) still shows on the
  armed turn.

### Config (`config.example.toml`, keys via `keys::`)
```toml
AGY_AUTO_COMPACT = false
[anvil]
auto_rollover = false
```

## Implementation plan
- W1 Gemini: `agy.rs`, `backends/agy_turn.rs`, `backends/harness_turn.rs` (dispatch in
  `compact_session` only if it lives there; else `backends.rs`), `dispatch/commands.rs`,
  `config.example.toml`; tests `crates/bot/tests/backends.rs` (auto off = no `/compact` sent;
  `AGY_AUTO_COMPACT=true` keeps the 3 existing `agy_rollover_*` tests green; `!compact` path
  success, no session, not advertised, failure), `crates/bot/tests/commands.rs` (agy allowed,
  others refused); docs `docs/agy.md#session-rollover`, `docs/dispatch.md` `!compact`,
  `docs/config.md`.
- W2 Anvil: `backends/harness_turn.rs`, the turn-end button site (`post_turn.rs` or `jobs.rs`),
  `router.rs`, `config.example.toml`; tests `crates/bot/tests/harness_rollover.rs` (auto off and
  not armed = no handoff spawned; armed = rollover runs below the threshold and the file is
  removed; auto on = today), `compact_offer` unit test; docs `docs/runner.md`, `docs/harness.md`
  (Rollover vs compaction line), `docs/config.md`.
- Existing tests that rely on auto rollover set the new key to `true` (smoke files under `tests/`
  too: `smoke_harness_rollover*.rs`).

## Verification
- `cargo test -p bot --test all backends::agy`
- `cargo test -p bot --test all commands::compact`
- `cargo test -p bot --test all harness_rollover::`
- `cargo xtask gate --only check-config`
- Unverified until a live build: the button click in a real client.
