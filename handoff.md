# Handoff — one continuation attempt for an output-limit step

Owner, 2026-12-02: "write handoff.md and add it to TODO.md; another LLM will do the work."
State: **implementation not started.** The only tracked changes from this thread are
`docs/designs/output-limit-retry.md`, this page and the TODO section `OL.*` — all uncommitted in
`main`'s working tree on purpose, so the next session can edit them freely. Start a branch per
[AGENTS.md](../AGENTS.md) (worktree `../saengharness-wt/<YYYY-MM-DD-HHMMSS>`, `origin/main`), never
commit on `main`.

Design of record: [docs/designs/output-limit-retry.md](../docs/designs/output-limit-retry.md).

## What to build

A step that ends with no text and no tool call because the model spent its whole output budget
reasoning gets **exactly one** continuation attempt with the existing nudge message, then fails
exactly as today.

## Why (measured 2026-12-02, thread `TH29`)

- Child `coder-2` (`profile agy_neon`, effort `high`) ran one tool call, then
  `events.jsonl` holds `{"type":"error","message":"The response hit its output token limit while
  still reasoning, …","source":"output-limit"}` followed by
  `{"type":"error","message":"Agent run error: The model ended after reasoning without producing
  a response. …"}` and `agent_exit` code 4.
- `common::llm::recovery::classify_stream_end` maps `FinishReason::Length` and a reasoning-only
  stop to `RecoverySource::OutputLimit`; `OutputLimit::is_retryable(true)` is `false`, so
  `harness::run` ends the run on the first occurrence.
- The `OUTPUT_LIMIT` / `REASONING_ONLY` texts are written as a continuation ("Redo this step
  thinking much more briefly…") but no live path ever sends them: the guards mark them final.
- Provider cap is 16384 output tokens and thinking counts against it, so the budget cannot be
  raised; the fix is the retry, not the cap.

## Do not touch (another session owns it)

Thread `TH30` is removing every agy/Gemini connection. Leave alone:
`crates/bot/src/agy_api/**`, `crates/bot/src/backend_taxonomy.rs`, `[provider_agy]` /
`[profile_agy*]` in `config.example.toml`, `docs/agy*.md`. Its two live findings, for the record:
`gemini-4-argon-*` and `gemini-3.8-flash-*` are no longer in `agy models` (argon replaced by
`gemini-4-carbon-*`), and the account answers `403 PERMISSION_DENIED … TOS_VIOLATION` on every
generate call. Neither is part of this task.

## The change

1. `crates/common/src/llm/recovery.rs` — one home for the cap. Today:

   ```rust
   // line ~47
   pub fn is_retryable(self, guards_enabled: bool) -> bool {
       !guards_enabled
           || !matches!(
               self,
               Self::RepeatGuard | Self::ReasoningRunaway | Self::Timeout | Self::OutputLimit
           )
   }
   ```

   Target: `pub const MAX_OUTPUT_LIMIT_RECOVERIES: u32 = 1;`,
   `pub const MAX_RECOVERIES: u32 = 3;` and

   ```rust
   pub fn retry_cap(self, guards_enabled: bool) -> u32 {
       if !guards_enabled { return u32::MAX; }
       match self {
           Self::RepeatGuard | Self::ReasoningRunaway | Self::Timeout => 0,
           Self::OutputLimit => MAX_OUTPUT_LIMIT_RECOVERIES,
           Self::StreamInterrupted | Self::ProviderError => MAX_RECOVERIES,
       }
   }
   pub fn is_retryable(self, guards_enabled: bool) -> bool { self.retry_cap(guards_enabled) > 0 }
   ```

   Unit tests live in the file's `mod tests`: move `OutputLimit` out of the "final" arm of
   `guard_sources_are_final_only_with_guards_on` and add
   `an_output_limit_gets_one_continuation_and_guards_stay_final`.

2. `crates/harness/src/run.rs` — use the per-source cap instead of one global streak.
   - `pub const MAX_RECOVERIES: u32 = 3;` (line 39) moves to `recovery.rs`; keep the name
     re-exported here (the test at line ~1984 uses it).
   - Line ~1272 `if !recovery.source.is_retryable(GUARDS_ENABLED) || streak >= MAX_RECOVERIES {`
     becomes a check against `recovery.source.retry_cap(GUARDS_ENABLED)`, with a second counter so
     an `output-limit` attempt is not charged to the stream-interruption streak (or the reverse).
   - The continuation send already exists at line ~1300
     (`history.push(Message::User(system(&recovery.message)))`) — no change needed there.
   - `give_up_log` (line ~276) keeps its wording rule; an output-limit give-up now reads
     "Giving up after N stream recoveries" instead of "never retried in-process". The retried
     attempt logs WARN `Stream recovery: continuing the step` with `source=output-limit`.

3. `crates/harness/tests/agent_loop.rs` — two tests modeled on
   `interrupted_stream_recovers_then_continues` (line ~690):
   - `a_reasoning_only_stream_recovers_once`: fake provider answers reasoning-only stop with no
     text, then `DONE`; assert the answer is `DONE`, exactly one `error` event with
     `source: "output-limit"` and 2 upstream requests.
   - `a_second_reasoning_only_stream_gives_up`: two reasoning-only stops; assert the run error
     carries the output-limit sentence and 2 requests, then a third is never made.

4. Docs, same change: `docs/llm.md` (`is_retryable` bullet ~90 and the "Guard trips are final"
   line ~148), `docs/harness.md` (recovery list ~94), and a new `docs/agent-lessons.md` entry
   (symptom, root cause, fix).

## Acceptance

- `cargo test -p common recovery` green, including the new unit test.
- `cargo test -p harness --test agent_loop output_limit` green (both new tests).
- `.githooks/pre-commit` gate passes (`cargo xtask gate`).
- Repo convention: docs updated in the same commit; `TODO.md` item ticked with measured counts.

## Out of scope

Raising an output cap, switching provider or effort automatically, and any change to
`RepeatGuard` / `ReasoningRunaway` / `Timeout` (still final while the guards are on).
