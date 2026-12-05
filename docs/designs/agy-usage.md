# agy quota (5h / weekly) on the cards

Owner request 2026-12-06 (TH thread on backend Gemini/agy): the summary card and the live progress
card show no 5h% / 7d% for an agy thread. Root cause (scout, confirmed): `Backends::usage_limits`
(`crates/bot/src/backends.rs` ~1152) has no agy branch and the bot reads no Google quota source.

## Goals
- An agy thread's summary card (and the live card meter, if cheap) shows `5h` and `7d` bars with
  their reset time, like codex/claude, from the agy CLI's own quota report.
- Source = the unmodified CLI's headless slash command `agy -p /usage --output-format json`
  (allowed by the Antigravity terms per [agy-api](../agy-api.md#terms-compliant-path-study-of-nightly-labsopenbot-2026-12-04):
  "headless CLI" is a supported interface). Same call OpenBot makes
  (`src/backend/antigravity-usage.ts`, local reference only).

## Non-Goals
- No Cloud Code (`cloudcode-pa`, `v1internal`) call, no token file read, no OAuth reuse
  (terms clause (a)). No account pooling/rotation.
- No per-model scoped bar in this change (the answer has per-model groups; we show one group).
- No new config key unless the probe TTL needs tuning (reuse `OPENCODE_PROBE_TTL`).

## Design
- D1 Probe: `crate::agy::usage::probe(cmd: &Path, home: Option<&Path>) -> Option<Quota>` runs
  `<AGY_COMMAND> -p /usage --output-format json --print-timeout 20s --log-file <null device>`
  (argument list, no shell), env as the bot's agy runs get it (same account home) plus
  `AGY_CLI_DISABLE_AUTO_UPDATE=true`; hard timeout 30 s, kill the process tree on timeout
  (existing process helpers). Runs off the reactor on a plain thread, like `grok_probe`.
- D2 Billed-prompt guard: parse stdout as JSON; when it has `num_turns > 0` or a non-empty
  `conversation_id`, the CLI treated `/usage` as a prompt (billed): discard, ERROR
  `op=agy.usage outcome=billed_prompt`, and stop probing for the process lifetime (a flag), so a
  CLI change never bills the owner repeatedly.
- D3 Parse: accept only `{status: "SUCCESS", command: {name: "usage", data: {groups: [{name,
  buckets: [{id, description?, window, remaining_fraction, reset_time?, disabled?}]}]}}}`.
  Window `"5h"` = five_hour, `"weekly"` = seven_day; other windows ignored. used% =
  `round(100 - remaining_fraction*100)` clamped 0..=100. Several buckets on one window in the
  chosen group: the binding one (highest used%). Group choice: the group whose bucket ids name
  the thread's model family (`gemini`, else first group with any window). `reset_time` RFC 3339
  to unix seconds; an untouched bucket (remaining 1.0, no description, reset ~ now + window) gets
  no reset suffix. Unknown shape = `None` + WARN `op=agy.usage outcome=unparsed` with the
  top-level keys only.
- D4 Wire: `Backends::agy_limits(backend, channel_id) -> Option<Limits>` (cached per agy
  account home for `OPENCODE_PROBE_TTL`, like `grok_limits`), called in `usage_limits` before
  the Claude fallback when the backend is `agy`. Live card: `card_meter` takes the same cached
  value for an agy job if the meter path allows a static snapshot (as OpenCode Go does: answer A
  of 2026-11-12, snapshot at job start, summary re-reads at end); else summary card only.
- D5 Logging: INFO `op=agy.usage outcome=ok five_hour=N seven_day=N ms=N`; ERROR on spawn
  failure/timeout/non-zero exit with exit code and stderr tail (no tokens; stderr redacted of
  emails). Never logs account email.
- D6 Fixture: one recorded answer in `crates/bot/tests/fixtures/agy_usage.json` (redacted), plus
  hand-made cases: billed-prompt answer, unknown shape, untouched bucket, two buckets same window.

## Implementation plan
1. Spike (orchestrator/owner machine, read-only): run the D1 command once with the owner's
   signed-in agy, confirm the JSON shape and that it reports `num_turns` 0 / no
   `conversation_id`; save the redacted answer as the fixture. If the CLI treats `/usage` as a
   prompt, stop and report (no implementation).
2. W1 coder: `crates/bot/src/agy/usage.rs` (D1-D3, D5) + `crates/bot/tests/agy_usage.rs` (D6,
   pure parse tests + a fake-CLI probe test for timeout and billed prompt).
3. W1 same coder: `backends.rs` `agy_limits` + `usage_limits` branch + card meter (D4); test that
   an agy thread's summary card limits come from the probe (fake CLI) and a non-agy thread never
   runs it.
4. Docs: `docs/agy.md` (quota section), `docs/agy-api.md` note that the path is now used,
   README row if it lists card bars.

## Verification
- `cargo test -p bot --test all agy_usage`
- `cargo test -p bot --test all backends`
- Manual (owner, after install): an agy thread's summary card shows 5h / 7d bars matching
  `agy -p /usage` run by hand.

## Risks
- `/usage` output shape is undocumented and may change: parse strictly, show nothing on change.
- A CLI version that bills `/usage` as a prompt: D2 guard stops after one call.
- Each probe spawns the CLI (~1-3 s); the TTL cache bounds it to once per TTL per account.
