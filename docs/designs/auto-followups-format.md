# Design: `!auto` reads misspelled follow-up blocks and re-asks per empty streak

Owner request 2026-11-27 (2 items). Doc owner pages: [auto-chip](../auto-chip.md),
[harness §followups](../harness.md#followups).

## Evidence (traced 2026-11-27)
- Reply seen: `<suggest_followings>{"followups":[{"prompt":"…","label":"…"}]}</suggest_followings>`,
  raw, no code fence (the fence in the owner's report was Discord quoting only). The code-span
  mask (`tag_block::Masked`) is therefore not involved; the tag name alone fails.
- `crates/bot/src/claude/stream.rs` `FOLLOWUP_TAG = tag_block::tag("followup")` =
  `(?i)<(/?)([a-z0-9_\-]*followup[a-z0-9_\-]*)>`. `followings` does not hold `followup`: no block.
- Fallback `split_bare_followups` needs only whitespace or a fence after the JSON object
  (`tag_block::json_to_end`); here `</suggest_followings>` follows: no chips.
- Result: `Backends::strip_followups` stashes nothing, the raw tag stays in the posted text,
  `jobs.rs` sees 0 chips.
- Item 2 root cause: `auto_chip::decide_with` reminds only while `reminded == false`; `reminded`
  is cleared only by `reset_chain` (owner message, any stop) and `set`. A reminder that worked
  leaves it `true`, so every later empty turn in the same chain stops at once
  (`Stop::Nothing`) without asking: the "did not ask again" the owner saw.

## Goals
- G1 Parse every plausible variant of the follow-up block, strip it from the posted text.
- G2 When a turn still yields no chip, the model is asked again, once per empty streak, with a
  question that tells "nothing left" from "forgot/wrong format".
- G3 A block-like text that still does not parse is logged (WARN, snippet) so the next variant is
  found from the log.

## Non-Goals
- No change to the harness `FOLLOWUPS` prompt text, the forbidden/owner-action filters, caps,
  ledger.
- No LLM call to repair a block; parsing stays deterministic.
- No markdown-list fallback (a plain "Next steps:" list in prose is not a block: too many false
  chips).

## Design

### W1 — tolerant parser (`claude/stream.rs`, `tag_block.rs` only if the tag rule moves there)
Variants to accept (each one a test row):
1. Tag name: any name holding `follow` (`suggest_followups`, `suggest_followings`, `followups`,
   `follow_ups`, `follow-ups`, `suggested_follow_ups`, `FollowUps`), any case. `FOLLOWUP_TAG`
   becomes `tag_block::tag("follow")`.
2. Attributes / spaces inside the tag: `<suggest_followups type="json">`, `< suggest_followups >`,
   `</ suggest_followups>`. `tag_block::tag` accepts optional whitespace after `<`/`</` and an
   optional `\s[^>]*` before `>` (shared with `llm_feedback`: its tests must stay green).
3. Mismatched open/close names (already supported) and an unclosed open tag whose body is a
   complete JSON object/array (today cut away with no chip): read chips from the JSON right after
   the open tag when `json_to_end`-style parse succeeds up to end or a stray close tag.
4. Bare JSON object followed by a close tag/stray tag only: `split_bare_followups` treats a
   trailing run of close tags (`</…follow…>`) and fences as whitespace.
5. List key aliases: `followups`, `follow_ups`, `followUps`, `follow-ups`, `suggestions`,
   `next_steps` (case-insensitive compare after removing `_`/`-`). `BARE_START` widens the same.
6. Chip key aliases: `prompt` (required; alias `task`), `label` (alias `title`).
7. Body wrapped in a fence inside the tag (```` ```json … ``` ````): strip the fence before parse.
8. Lenient JSON: trailing commas before `]`/`}` removed, curly quotes `“ ”` as `"` only when strict
   parse failed (retry once).
- G3: after strip, if the text still matches `(?i)<[^>]*follow` or `"followups"` and no chip was
  read: WARN `followups: block not read` (`channel`, `snippet` first 200 chars, redacted by the
  logger) in `Backends::strip_followups` (it has the channel id).
- The strip keeps today's rule: a block with prose and no chip stays in the text; a block of
  JSON/tags only is cut.

### W2 — reminder per empty streak (`auto_chip.rs`, `jobs.rs`)
- In `jobs.rs` auto seam: when the finished turn brought ≥1 chip, clear `reminded`
  (`auto_chip::set_reminded(conn, cid, false)`, only when the chain read says `reminded == true`,
  to skip a write per turn). `decide_with` is unchanged: first empty turn of a streak reminds, a
  second empty turn in a row stops `Stop::Nothing`.
- `REMIND_PROMPT` reworded (English, one block only, no repeat of the answer):
  `Your last answer had no follow-up block I could read. Is there really nothing left to do for
  this thread's task, or did the block go missing or use the wrong format? If steps are left,
  reply with only the block in exactly this format: <suggest_followups>{"followups":[{"prompt":"...","label":"..."}]}</suggest_followups>
  If nothing is left, reply with one line saying why and an empty block: <suggest_followups>{"followups":[]}</suggest_followups>`
- Infinite loop guard: reminder turns count toward the chain cap as today (`count_auto_turn`);
  two empty turns in a row always stop.
- `reminding()` notice text unchanged.

### Docs
- `docs/auto-chip.md`: decision table row "none, already reminded" reads "second empty turn in a
  row"; State section: `reminded` also cleared by a turn with chips; The reminder section new
  text; Tests list.
- `docs/harness.md` §followups parser bullets: the variants list (W1).
- `docs/smoke-checks.md`: rows for both smokes.

## Implementation plan
- W1 (coder, branch A). Files: `crates/bot/src/claude/stream.rs`, `crates/bot/src/tag_block.rs`,
  `crates/bot/src/backends.rs` (WARN only), `crates/bot/tests/claude_stream.rs`,
  `crates/bot/tests/tag_block.rs`, `tests/smoke_followups.rs` (extend: a live reply in the
  misspelled form gives chips), `docs/harness.md`, `docs/smoke-checks.md` (W1 rows).
  Tests: one table test, one row per variant 1–8 (chips + stripped text), plus negatives: a
  `<follow>` word in prose with no JSON stays text and gives no chip; a tag quoted in backticks
  stays text; `llm_feedback` tests unchanged and green.
- W2 (coder, branch B). Files: `crates/bot/src/auto_chip.rs`, `crates/bot/src/jobs.rs`,
  `crates/bot/tests/auto_chip.rs`, `crates/bot/tests/jobs.rs`, `tests/smoke_auto_chip.rs`,
  `docs/auto-chip.md`, `docs/smoke-checks.md` (W2 rows).
  Tests: `jobs::auto_mode_reminds_again_after_a_turn_with_chips` (empty → remind → chips →
  queued → empty → remind again → empty → stop); reminder wording test updated; red first with
  today's code (second empty turn stops).
- `docs/smoke-checks.md` is touched by both: W1 adds its row, W2 its row; the merge resolves by
  hand if they collide (append-only rows).

## Verification commands
- `cargo test -p bot --test claude_stream --test tag_block --test llm_feedback` (W1)
- `cargo test -p bot --test auto_chip --test jobs auto_mode` (W2)
- `cargo xtask check-config`, `cargo fmt --check`
- Smokes: `cargo test --test smoke_followups -- --ignored`, `cargo test --test smoke_auto_chip -- --ignored`
