# Reference builds — calibrating the scorer

One prompt, already solved by a strong model, kept so the **judge** can be
checked. `!eval calibrate` re-scores what is here through the identical judge,
rubric and prompt shape a candidate gets.

A reference that scores **below `SAENGHARNESS_EVAL_CALIBRATION_MIN` (default 90)**
means the *rubric or the judge* drifted. It says nothing about whatever a
candidate scored that day, and the fix belongs in the mark scheme, never in
somebody's score.

## Layout

```
prompt-eval-suite/
  sand-physics.md            ← the prompt (sent verbatim to the agent under test)
  rubrics/sand-physics.json  ← the mark scheme (judge only)
  reference/sand-physics/    ← a known-good solution (calibration only)
      index.html
```

The directory name must match the prompt stem exactly. Discovery globs
`*.md` at the top level only, so nothing in here — including this file — is
ever picked up as a prompt of its own.

## Creating one

1. Run the suite with a strong target (`!eval target claude`, then `!eval start`).
2. Look at what it built in `eval-runs/<stem>-<YYYYMMDD><NN>/`. If it is not
   work you would call a good answer, do not keep it.
3. `!eval promote eval-runs/<stem>-<YYYYMMDD><NN>`

Promotion drops the runner's own `stats.json`, `result.json` and `report.md`,
and refuses to replace an existing reference unless you pass `--overwrite` —
silently swapping the baseline makes every earlier calibration number
incomparable with no trace of why.

Writing a reference by hand works, but invites a baseline that never went
through the pipeline it is supposed to calibrate.

## Rules that keep the number meaningful

- **Never shown during a scored run.** A "correct answer" in the judge prompt
  would cost points for the other designs the prompts explicitly allow
  (dungeon-crawler accepts BSP *or* cellular automata) and cap every candidate
  at this build's own quality. This is a check on the instrument, not a mark
  scheme.
- **The judge is never told it is grading a reference.** A grader that knows it
  is marking the baseline is no longer running the measurement a candidate is
  put through.
- **What is graded is a copy.** Artifacts are copied into
  `eval-runs/<stem>-calib-<YYYYMMDD><NN>` and the tamper hash is taken over the
  copy, so a judge that writes to disk cannot reach what is committed here.
- **Re-make the reference when the prompt changes.** An edited `.md` leaves the
  old reference answering a question that is no longer asked, and nothing
  detects that automatically.
