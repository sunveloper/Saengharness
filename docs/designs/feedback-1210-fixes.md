# Feedback 2026-12-10 fixes (rows #1, #2, #8-#11, #13, read gate description)

Source: owner-sent feedback export `feedback-saengharness-20261210-1715.md` (13 rows). Triage done in
thread; rows #3, #4, #5, #12 rejected (behaviour by design or already recovered by
`recover_string_replacements` / aliases); #6/#7 reduced to a description fix.

## Goals
- G1 (#1): tests run from an agent shell in an in-place thread pass without `env -u SAENGHARNESS_WORKSPACE`.
- G2 (#2, owner gate answer 2026-12-10 "skip"): an in-place task with no approved design hands over
  with no drift review and no `override_reason`; the per-item reviewer pass stays required.
- G3 (#9, #10): `str_replace` not-found error names the likely cause (literal `\n` escapes in
  `oldString`, file EOL).
- G4 (#8, #13): `code_search` accepts `-r` as a no-op; `-o` gets an explicit unsupported message;
  description states the supported flags.
- G5 (#11): a brief whose `files.write` names a concrete path that does not exist gets a warning in
  the spawn result (not a refusal: new files are legal).
- G6 (#6, #7): `read_files` description says whole-file reads of big files may return an outline;
  use offset/limit.

## Non-Goals
- No Write append mode, no diff in Edit results, no more payload recovery (#3, #4, #5, #12).
- No opt-out of the read gate.
- No auto-widening of a brief's write scope (#11).
- No change to worktree-mode drift review (approved design still needs it).

## Design
- D1 (G1). Root cause: `terminal::KEPT_ENV_VARS` keeps `SAENGHARNESS_WORKSPACE` for the
  check-branch hook (owner 2026-12-08), so every test binary started from the shell reads
  `common::rule_hook::in_place()` = true. Fix: the shell gets a hook-only marker instead.
  `terminal::scrub_env` drops `SAENGHARNESS_WORKSPACE` and, when it was `in_place`, sets
  `SAENGHARNESS_HOOK_IN_PLACE=1`; `xtask/src/check_branch.rs::in_place` reads
  `SAENGHARNESS_HOOK_IN_PLACE == "1"` (keep reading `SAENGHARNESS_WORKSPACE` too, so a hook run
  from a non-harness backend shell still works). No library code reads the new name.
  Child harness processes are spawned by the harness, not through `scrub_env`: unaffected.
- D2 (G2). `notebook::drift_verdict`: `task.base_sha` empty = no approved design = `Ok("not needed")`,
  whatever `base_tree` says. `base_tree` stays the diff base for a drift brief that is still sent.
- D3 (G3). `edit.rs::not_found(old, content)`: append one hint when it applies:
  `oldString` holds a literal backslash-n and no real newline while the file has no literal
  backslash-n at that text: "oldString contains literal \n escapes; send real newlines";
  always end with `file eol: lf|crlf|mixed` (reuse the existing eol helper). No new matching
  strategy (a guessed unescape could edit the wrong place).
- D4 (G4). `search.rs` flag parser: `-r` / `--recursive` accepted and ignored (recursion is the
  default); `-o` / `--only-matching` -> `"-o (only-matching) is not supported; matches return
  whole lines"`. `DESCRIPTION`: one line "Recursive by default (no -r); unsupported: -o, -P".
- D5 (G5). `tools/agents.rs` spawn: for each `files.write` entry with no glob metacharacter whose
  path does not exist under the child cwd, add one line to the spawn result:
  `warning: files.write path <p> does not exist (fine for a new file; check the name)` and INFO
  `op=agent.brief.missing_write_path path=...`.
- D6 (G6). `files.rs::READ_FILES_DESCRIPTION`: add "A whole-file read of a big source file may
  return a folded outline; read the part you need with offset/limit."

## Implementation plan (in place, one coder at a time, order)
- W1 D4+D6 tool descriptions/flags: `crates/harness/src/tools/search.rs`,
  `crates/harness/src/tools/files.rs`, tests in the harness test module that covers code_search
  flags, `docs/harness.md` (Tools / Read gate sections).
- W2 D3: `crates/harness/src/tools/edit.rs`, `crates/harness/tests/tools_files.rs`, `docs/harness.md`.
- W3 D2: `crates/harness/src/tools/notebook.rs`, `crates/harness/tests/merge.rs`
  (`in_place_drift_uses_base_tree` expects the opposite today: update it, add a design-approved
  in-place case that still needs drift), `docs/orchestrator.md` (drift lines ~1190, ~1444).
- W4 D5: `crates/harness/src/tools/agents.rs`, `crates/harness/tests/tools_agents.rs`, `docs/orchestrator.md`.
- W5 D1: `crates/harness/src/tools/terminal.rs`, `crates/harness/tests/tools_exec.rs`
  (`scrub_env_keeps_workspace_marker_but_drops_other_bot_vars` changes meaning),
  `xtask/src/check_branch.rs` + its tests, `docs/dev-scripts.md#check-branch`,
  `docs/agent-lessons.md` (mark the 2026-12-08 / 2026-12-10 entries fixed).

## Verification
- `cargo test -p harness --test all <filter>` per item (filters: the touched test names).
- `cargo test -p xtask check_branch` for W5.
- W5 acceptance: in this in-place thread, `cargo test -p common --test all rule_hook_r7` with no
  `env -u` prefix passes (10 tests that fail today).

## Outcome
- Done 2026-12-10, one commit on main `4bd2aa6` (in place, unpushed at handover). Drift review: pass
  (nits only: message reads `File EOL: lf.` not `file eol: lf`; D3 hint fires only when the
  unescaped text exists in the file; `HOOK_IN_PLACE_ENV` lives in `crates/harness/src/tools/terminal.rs`).
- Filtered runs (with `env -u SAENGHARNESS_WORKSPACE -u SAENGHARNESS_ORCH_MAIN_ONLY`):
  `code_search` 7, `tools_files` 50, `drift`+`notebook::` 24, `tools_agents` 75, `tools_exec` 63,
  `cargo test -p xtask check_branch` 7; all 0 failed. Full suite not run.
- Symbols: `edit.rs::not_found(old, content)` + `process_str_replace` appends `File EOL:`;
  `agents.rs::missing_write_warnings` (INFO `op=agent.brief.missing_write_path`);
  `notebook::drift_verdict` early return on empty `base_sha` (INFO `op=notebook.handover drift=not_needed`);
  `check_branch::in_place_from(workspace, hook_marker)`.
- Pre-commit `check-config` rejected the multi-line `env::var` reads in `check_branch.rs::in_place`
  (comment above did not cover them); fixed with trailing `// config-ok:` per line.
- Unverified: G1 in a live shell (this thread's shell runs the old binary): TODO FB1.
