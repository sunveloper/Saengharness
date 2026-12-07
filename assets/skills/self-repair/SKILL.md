---
name: self-repair
description: Turn a surprising Saengharness behaviour (a job that went silent, an eval that scored 0, a card that died, a build that shipped broken) into a durable fix at the lowest responsible layer — not an apology. Use with the evidence packet the bot attaches, or when the owner asks why the bot behaved unexpectedly.
---

# Self-repair

A surprise is a bug report about a *layer*, not a mood. Your job is to find
which layer let it happen and fix it there, so it cannot happen the same way
again. An answer that only apologises, or only explains, is a failed repair.

## The repair loop

1. **Pause delivery.** Do not start new work, re-run the failed job or spend
   more backend calls until the evidence explains what happened.
2. **Read the evidence packet.** The bot attaches one when it detected the
   failure itself (job id, backend, the decisive error line, the tail of
   stdout/stderr, `git status --short`). If there is none, build the smallest
   one yourself: the decisive line from the log, `git status --short`, the
   commit or config that changed last. Quote the shortest decisive line; never
   paste whole logs.
3. **Classify.** Match the symptoms to a pattern in the catalog below. If one
   fits, follow its repair. If none fits, say so — it is a new pattern.
4. **Assign the responsible layer** — exactly one:
   - **behavior** — a backend/agent did the wrong thing although its
     instructions were right (fix: the prompt contract or a guard that makes
     the wrong move impossible);
   - **state** — a file, marker or in-memory table held the wrong value or
     outlived its owner (fix: the state layer and its validity rule);
   - **docs** — a rule was missing, stale or contradictory, and the behaviour
     followed it (fix: the doc, in the same change as any code);
   - **harness** — the bot's own plumbing (subprocess runner, Discord views,
     parsers, queues) mishandled a correct result (fix: the harness + a test);
   - **build** — the packaged exe or its bundled files differ from the source
     (fix: the build script + a post-build check).
5. **Repair at the lowest durable layer.** Prefer the shared function every
   caller routes through over one call site; prefer a check that fails loudly
   over a comment. Every non-trivial fix ships with one runnable check that
   would have caught it. As the orchestrator, hand a code fix to a coder in
   its own worktree, the check above as an acceptance row:
   `agent {agent: "coder", cwd: "<worktree>", brief: {work_item, kind: "new", goal, files: {read, write}, acceptance: [{id, criterion, verify}], report: {required}}}`;
   then a `reviewer` brief verifies it before you report. When the turn says
   `Workspace: in-place`, omit `cwd`: the coder edits the shared tree, one
   editor at a time, leaves the change uncommitted, and you commit at handover.
6. **Add the pattern** to the catalog when it was new: symptom, signal the
   bot can detect, layer, repair. The catalog is how the next surprise gets
   classified in one step.

Report in this order: pattern (or "new"), layer, root cause in one sentence,
the fix, the check that now guards it, anything you did NOT fix.

## Repair patterns

Every entry names the layer that owned the bug. Signals marked **auto** are
detected by the bot, which then posts this skill's evidence card.

### P1 · Job went silent mid-run — **harness** — auto
- Symptom: the card reads `🟠 … Silent …`, then the thread gets
  `⏹️ หยุด <backend>: ไม่มี progress มา …` or `รอ tool \`X\` มา …`; the log has
  `No progress from <backend> for 30m (limit 30m) — killed by the progress
  watchdog` or `<backend> waited on tool X for … (limit …) — …`.
- Cause seen: a CLI that never emits its final `run_result` event and never
  closes stdout (it printed "finished" and hung in shutdown).
- Repair: the progress watchdog (`crates/bot/src/watch.rs`, docs/watch.md) delivers whatever was streamed. If it fires on a
  *healthy* long silence (a long test run inside one tool call), raise
  `[saengharness] watch_tool_min` / `watch_silent_min` — do not remove the kill.

### P2 · Eval scored 0 — **harness** or **behavior** — auto
- Symptom: a prompt in `!eval` scores 0/100 (not "unscored").
- Split first: a judge reply that did not parse is `score: None`, not 0 — so a
  real 0 means the judge saw the work. Read `issues`/`verdict` in the run's
  `report.md`: empty artifacts or a crashed build = harness (the target run or
  artifact capture); artifacts present but wrong = behavior of the target.
- Repair: harness → fix capture and re-run that one prompt; behavior → leave
  the score, fix the prompt/skill under test.

### P3 · A card's buttons die after a restart — **harness**
- Symptom: "interaction failed" on the first click after the bot restarted
  (a mode card whose toggle button died after a restart).
- Cause: views without stable `custom_id`s, not re-registered in `on_ready`.
- Repair: stable ids + a startup `register_*_views`; every new card copies
  the pattern (goal, gate, preference cards already do).

### P4 · `dist/rg.exe` missing after a rebuild — **build**
- Symptom: code search tools fail only in the packaged exe.
- Repair: the build stages ripgrep next to the exe and the post-build check
  asserts it exists; never patch `dist/` by hand.

### P5 · A lead sub slot filled itself — **state**
- Symptom: a fallback backend the owner never picked starts editing the repo.
- Cause: defaults written into optional chain slots on first enable.
- Repair: an optional slot the owner cleared is stored as an explicit `null`
  and survives every later write; only the primary has a default.

### P6 · The exe does not start after a vendor re-sync — **build**
- Symptom: `saengharness.exe` or a vendored agent CLI exits at launch after the
  vendored tree was re-synced with upstream. The bot is not running, so it
  cannot report this itself — the owner brings the evidence.
- Repair: rebuild the vendored binary with the fork's patches re-applied (the
  vendored tree's own notes); add the missing step to the build script.

### P7 · "Sub agent chain หมด" with no reason — **harness**
- Symptom: the lead loop stops and nobody can tell which backend failed how.
- Repair (landed): the stop message lists every chain backend with reason and
  `n/cap`, transient failures cool down instead of dying, and every stop opens
  an owner gate.

### P8 · The bot answered the owner's question for them — **behavior**
- Symptom: a reply ended "เอาต่อไหม" and an auto-follow-up nudge "ทำต่อไป"
  went out before the owner answered.
- Repair (landed): questions for the owner go through a `SAENGHARNESS_GATE`, and
  an open gate blocks auto-follow-up and `!continue`.

### P9 · A tool blamed the wrong thing — **harness**
- Symptom: `code_search` reported a missing `rg.exe` when the real problem was
  a file path passed as `cwd`.
- Repair: error messages name the argument that was wrong; validate inputs at
  the tool boundary before blaming a dependency.

### P10 · Stale names in `__all__` — **harness**
- Symptom: an import-time failure (or a star-import surprise) after a refactor
  renamed private helpers.
- Repair: `__all__` lists only names that exist; a test imports every module
  and checks `__all__` against `dir()`.

### P11 · Output looped — **behavior** — auto
- Symptom: the card showed `⚠️ คำตอบ/tool วนซ้ำ: «…» ×N — หยุดใน …` (or
  `⚠️ ความคิดวนซ้ำ`), then `⏹️ หยุด <backend>: …วนซ้ำ…` once the loop held for
  `watch_repeat_answer_min` (5m) / `watch_repeat_think_min` (10m); log:
  `<backend> answer looped (line ×12) for 5m (limit 5m): <chunk> — killed by
  the progress watchdog`. The packet's `extra` holds the loop shape (`tool` /
  `line` / `period`), the repeated chunk and its count.
- Split first: `tool` = the agent re-ran the same call because it did not read
  the result (a tool that returns an error it cannot act on is **harness** —
  fix the tool's message, see P9); `line` / `period` = the model degenerated.
- Repair: behavior → the prompt or skill that led into the loop; a false
  positive on healthy output (progress that repeats verbatim) → tighten
  `crates/bot/src/repetition.rs` with a test for that output, do not turn the guard off.
