# agy session rollover (compact / clear)

Status: implemented 2026-12-08. Evidence: [spikes: agy ACP `/compact`](../spikes.md#agy-acp-compact-2026-12-08-agy-1526).
Backend `agy` only ([agy](../agy.md)); Grok shares `acp.rs` but is out of scope.

## Goals
- The bot decides when an agy thread's ACP session gets compacted, from numbers it already receives, never from the model's own "run /compact" advice.
- Thresholds reuse the claude rollover decision (`claude/rollover.rs` `Limits` + `should_rollover`): turns and prompt tokens.
- Completed work (repo goal met) clears the session, so the next task starts with a fresh context.
- Owner revision 2026-12-08: the token limit is 256k for both claude and agy (claude default raised from 150k).

## Non-Goals
- Claude-style handoff summary + seed (`fit_seed`): agy has a native `/compact`; no handoff turn.
- Cache-hit ratio, idle-time and 5h-quota triggers (answer of 2026-12-08): later, once the two base triggers have data.
- Orchestrator `handover` trigger: the orchestrator runs only on Anvil (`orchestrator::mode`, [orchestrator](../orchestrator.md)), so an agy thread never reaches `handover`. The agy counterpart is the repo goal reaching `done`.
- Grok (`Flavor::Grok`): its command list is unrecorded.

## Facts the design rests on (spike 2026-12-08, agy 1.5.26)
- `compact` is in `available_commands_update`; run it as a plain `session/prompt` with text `/compact`.
- The `/compact` turn: `stopReason: end_turn`, no `agent_message_chunk` (empty text), one `usage_update`, billed (852 output tokens).
- `usage_update {used, size}`: `used` = previous call's `totalTokens`; `size` = 1048576. Floor ~17.4k (CLI system prompt + tools).
- Today `acp.rs:863` emits `Progress::Context {used, size}`; `CardFeed::push` (`agy_turn.rs:345`) drops it.

## Design
### State
- New const `AGY_STATE_FILE = "agy_rollover.json"` in the session dir, next to `acp::SESSION_FILE`.
- Reuse `claude::rollover::RolloverState` + `load_state`/`save_state`. Fields used: `turn_base` holds turns since the session opened or was last compacted (a counter, not a transcript length: doc comment updated); `prefix_tokens` = the last `used`. `inject_hash`, `pushed` unused.

### Recording (after every non-ping turn)
- `CardFeed` keeps the last `Progress::Context.used` (`last_used: Option<u64>`).
- After `prompt` returns Ok: `prefix_tokens = last_used` else `usage.tokens.input + usage.cache_read` (fallback when no `usage_update` came); `turn_base += 1`; save.
- Session file removed or a new session id saved (`!keep && !session.reopened` path, `!clear`): state reset to default.

### Decision (start of the next turn, before the owner's prompt)
- In `acp_turn`, after `apply_pick`, before `prompt`: `should_rollover(state.turn_base, state.prefix_tokens, false, &limits)`.
- `limits = Limits {max_turns: AGY_ROLLOVER_TURNS, max_tokens: AGY_ROLLOVER_TOKENS, push_min_tokens: 0}`; a value <= 0 disables that trigger.
- Hit, session reopened (fresh sessions are skipped), and `compact` advertised in the session's `available_commands_update`: send `client.prompt(session, "/compact", AGY_COMPACT_TIMEOUT)`; its usage goes to `stash_usage` with the turn's own (billed). Then reset the state and record `used` from that turn.
- Hit but `compact` not advertised (older CLI, changed list): fall back to clear (below) before the turn, so this turn opens `session/new` with the memory prefix (`fresh` path in `run_agy_turn`).
- `/compact` failed (error, timeout, `failure` set): WARN, keep going with the owner's prompt on the uncompacted session; state not reset, so the next turn retries once more; a 2nd consecutive failure falls back to clear.
- Owner prompt latency: one extra model call only on the triggering turn. The card shows a `compacting session` line (live progress `Message`).

### Clear
- `acp::clear_session(dir)`: delete `SESSION_FILE` + `AGY_STATE_FILE`; next turn = `session/new` + memory prefix + global rules sync (existing `fresh` path).
- Triggers: (1) compact fallback above; (2) repo goal reaches `done` (`goal.rs` `EventKind::Met` with `Status::Done`) for every agy thread bound to that repo (`!clear` already wipes manually).

### acp.rs changes
- `Session` keeps `commands: Vec<String>` from `available_commands_update` (names only). The update arrives during the first `prompt`, not on open: store it per session in the client (`AcpClient.commands`) and persist names in `AGY_STATE_FILE` so the next turn knows before its first prompt. Unknown (`None`) = assume advertised once, a failure then falls back to clear.
- A `/compact` turn with empty text is not a failure for `Flavor::Agy` (the Grok `EmptyAnswer` rule stays Grok-only).

### Config (`config.example.toml`, top-level like the other `AGY_*` keys, read as `keys::NAME`)
```toml
# agy session rollover (docs/designs/agy-rollover.md): /compact when the session hits either limit
# (turns since open/compact, prompt tokens = last usage_update.used). <= 0 disables that trigger.
AGY_ROLLOVER_TURNS = 100
AGY_ROLLOVER_TOKENS = 256000
# Timeout of the /compact call (ms).
AGY_COMPACT_TIMEOUT_MS = 300000
# Clear agy sessions of a repo when its goal reaches done.
AGY_CLEAR_ON_GOAL_DONE = true
```
Defaults = the `[claude] rollover_turns` / `rollover_tokens` values after the change below. 256k on a 1M window = early on purpose: input cost and latency grow per turn long before the window fills.

### Claude default raised (owner revision 2026-12-08)
- `[claude] rollover_tokens` 150000 -> 256000; `ROLLOVER_TOKENS_DEFAULT` (`claude/rollover.rs:14`, shared by the harness state default) 120_000 -> 256_000 so the code default and the example agree.
- Why 150k was low: it was sized for a 200k window (`docs/config.md:214` "(200k window)"), with `[claude] autocompact = 160000` just above it. The CLI's own compaction at 160k would fire before a 256k rollover ever could, so `autocompact` moves with it: 160000 -> 300000 (CLI clamp 100k..=1M; needs a model window > 300k, i.e. a 1M-context model; on a 200k model the CLI hits its window first and compacts itself, which is the pre-change behaviour).
- `rollover_push_tokens` stays 120000 (a floor for the after-push rollover, unrelated to the window).
- `rollover_turns` stays 100. Turns vs tokens: prefix growth per owner turn is the new messages + tool results, estimated (not measured: agy `turn_usage` rows sum every internal model call, so they show billed tokens, not prefix size) at ~2k-8k per short turn and 20k+ per tool-heavy one; 256k ≈ 30-120 turns. The `op=agy.rollover decision` log (`turns`, `prefix_tokens`) gives the real ratio after rollout. Turns are a separate guard (stale history), not a token proxy: 100 keeps a session from living forever on tiny turns.
- Files: `config.example.toml`, `crates/bot/src/claude/rollover.rs`, test `crates/bot/tests/claude_run.rs:487` tuple `(100, 256_000, 120_000)` + autocompact default, `docs/config.md:205,214`.

### Logs (`op=agy.rollover`)
- INFO `decision` (`channel`, `session`, `turns`, `prefix_tokens`, `reason`=turns|tokens|none, `action`=compact|clear|none).
- INFO `compacted` (`ms`, `used_before`, `used_after`, `output_tokens`).
- WARN `compact_failed` (`error`, `attempt`, `next`=continue|clear). ERROR `state_write_failed` (`path`, `error`, `next`=counters reset next turn).
- INFO `cleared` (`trigger`=fallback|goal_done, `channel`).

## Deviations in the implementation (2026-12-08)
- `agy_rollover.json` carries two extra fields next to `RolloverState`: the advertised command names and a `compact_failures` counter (`RolloverState` has no slot for them).
- The `/compact` call's usage is added into the owner turn's usage row (one ledger row per turn, not two).
- Goal-done clearing finds a repo's agy threads by scanning the sessions dir (`backend.txt` + pending repo), not a thread registry. Extra ERROR `op=agy.rollover clear_failed`.
- A 2nd compact failure clears the session files mid-turn; the owner prompt of that turn still runs on the old session, the next turn opens `session/new`.
- A failed owner prompt after a successful `/compact` does not save the reset state: the next turn compacts again (one extra call, harmless).
- The rollover state is saved only after a turn with `failure: None`; a failed owner prompt also drops a pending `compact_failures` increment, so the 2nd-failure clear can come a turn later.
- The decision runs in `run_agy_turn` (before `acp_turn`), not inside `acp_turn`; same effect.
- Fallback `cleared` log carries no `channel` field (job id only). Open follow-up.
- The `jobs.rs` wiring that calls `goal_done` on `Status::Done` has no test of its own; `Backends::clear_agy_for_repo` is tested directly.

## Implementation plan
0. Claude defaults (section above): `config.example.toml` `[claude] rollover_tokens = 256000`, `autocompact = 300000`; `ROLLOVER_TOKENS_DEFAULT = 256_000`; test tuple in `claude_run.rs`; `docs/config.md`. Verify `cargo test -p bot --test claude_run settings_`.
1. `agy/acp.rs`: `commands` capture from `available_commands_update`; `clear_session`; `AGY_STATE_FILE`. Tests `crates/bot/tests/agy_acp.rs`: commands parsed from a fixture with `compact`; empty-text `/compact` turn is `failure: None`.
2. `common` config keys `AGY_ROLLOVER_TURNS`, `AGY_ROLLOVER_TOKENS`, `AGY_COMPACT_TIMEOUT_MS`, `AGY_CLEAR_ON_GOAL_DONE` + `config.example.toml` (above). `cargo xtask check-config`.
3. `backends/agy_turn.rs`: `CardFeed.last_used`, record after the turn, decision + `/compact` before the prompt, fallback clear. Tests `crates/bot/tests/backends.rs` with the fake ACP: (a) state at limit, compact advertised: `/compact` sent before the owner prompt, state reset; (b) not advertised: `session/new` instead of reopen; (c) compact fails twice: 2nd turn clears; (d) below limit: no extra prompt.
4. Goal done hook: clear agy sessions of the repo. Test in `crates/bot/tests/` goal suite: done event deletes both files for an agy thread only.
5. Docs: `docs/agy.md` new section `## Session rollover` + log lines; `docs/spikes.md` link back; README untouched (no index change).

## Verification
- `cargo test -p bot --test agy_acp`
- `cargo test -p bot --test backends agy_`
- `cargo xtask check-config`
- Optional live: a thread with `AGY_ROLLOVER_TURNS = 2`, 3 owner turns, log shows `op=agy.rollover action=compact` and `used_after < used_before` on a session past the ~17.4k floor.
