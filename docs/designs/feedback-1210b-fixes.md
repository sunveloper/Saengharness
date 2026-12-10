# Feedback 2026-12-10 19:20 fixes (rows #1-#4, #6, #7)

Source: owner-sent export `feedback-saengharness-20261210-1920.md` (7 rows, build `.184928`).
Triage: [llm-feedback-triage item 34](../llm-feedback-triage.md#34-saengharness-2026-12-10-rows-1-7-build-184928--done-2026-12-10-main-79d5c38).
Row #5 rejected; #3 partial; #6 whitelist part rejected.

## Goals
- G1 (#1, P1): in an in-place thread no guard restore deletes an untracked file that another agent
  created. No data loss from a misattributed strike.
- G2 (#1, #6): a path written by an agent's own file tools (`write_file`, `str_replace`) while
  another agent's shell command runs is not judged as that other agent's change (no strike, no
  restore).
- G3 (#4, #7): a `replacements` string that is not valid JSON gets an error naming the parse
  position and character, and saying `Edit` and `str_replace` are the same tool and take the same
  arguments.
- G4 (#2): an orchestrator brief with several independent defects is refused once, listing every
  defect.
- G5 (#3): in place, a child's attestation does not report `not listed` / `out of scope` for paths
  that earlier accepted items changed.

## Non-Goals
- No read-only-utility whitelist that skips the shell guard (#6): `sed -i`, `awk` with `>`, `xargs`
  bypass it, and it does not fix #1.
- No auto-repair of broken JSON in `replacements` (#4, #7): a guess can edit the wrong place.
- No plan-time brief validation in `notebook plan` (#2): it needs the tree and test targets at plan
  time. Revisit if refusals stay frequent after G4.
- No pre-commit gate run at a coder's turn end (#3): repo-specific, slow. The brief text route
  already lives in `docs/agent-lessons.md`.
- No change to the bigger inline output limit or stash notice (#5).
- No change in worktree mode: each child has its own tree there, so G1/G2 do not arise.
- Shell-command writes by a concurrent agent stay unattributed (only file-tool writes go into the
  ledger). Ceiling: a coder's `cargo fmt` beside a reviewer's command is still blamed on the
  reviewer; D1 keeps that from losing data.

## Design
- D1 (G1). `shell_guard.rs::undo`: when `in_place()` holds and the role is not the one that owns
  the tree's editor lock, a denied path that was absent in `pre` (untracked new file, `pre.entries`
  has no worktree blob and HEAD has none, same test as `git::presence_mismatch`) is not restored:
  it is struck, kept on disk, and the refusal text says `kept: <path> (new file in a shared tree;
  not deleted)`. Log `WARN op=shell_guard.restore_skip reason=in_place_new_file path=... role=...`.
  Tracked paths are restored as today (their content is in `pre`, nothing is lost).
- D2 (G2). Session write ledger. New module `crates/harness/src/write_ledger.rs`:
  - `record(session_dir, agent, path)` after every successful `write_file` / `str_replace` (all
    roles), keyed by the repo top level (`git::toplevel`) and the repo-relative path, with a
    monotonic stamp. Store: a JSON lines file `<thread session dir>/write_ledger.jsonl` (thread dir
    as `efficiency::stash_dir` uses it, so parent and children share one file), plus a mutex.
  - `others_since(session_dir, agent, root, since) -> BTreeSet<String>`: paths written by any
    agent other than `agent` after `since`.
  - `judge_call` (layer 4) and the turn-end cross-check (method A) drop `others_since(caller,
    root, call_start)` from `changed` before `denied_paths`, and log
    `INFO op=shell_guard.ledger_excused paths=N agent=...`.
  - The orchestrator's turn-end check reads the ledger too: a path a child wrote with its file tools
    is excused (overlaps `editor_lock::excuse_changes`; harmless).
  - Cleared per turn of the top-level agent (truncate on turn start) to bound size.
  - ponytail: a file shared by the processes of one thread; if children ever run in another
    process, `record` is still visible (file), only the mutex is per process; JSON lines appends
    of one line are atomic enough on NTFS/ext4 for this use.
- D3 (G3). `tools/edit.rs::check_replacements`: when the string fails `serde_json::from_str`, keep
  the error `e` and report `{at} is a string that is not a valid JSON array ({e}, near `<20
  chars around e.column()>`); send a raw array of {oldString, newString} objects, not a string.
  Edit and str_replace are one tool with the same arguments.` A string that parses but is not an
  array keeps today's message plus the same last sentence.
- D4 (G4). `tools/agents.rs` brief validation for the orchestrator: collect the outcomes of
  `unwritable_scope`, `notebook::brief_check` and `bad_cargo_verify` into a `Vec`, then refuse once
  if it is non-empty. The refusal text joins them as numbered lines; the guard tag/route is the one
  of the first defect (`scope_class` routes to an authorized role, so it stays first). Earlier
  checks that later ones depend on (`brief::parse`, resume/revision scope merge) still return
  early.
- D5 (G5). Confirm the cause first (test before code): in place, spawn item A, accept it, spawn
  item B; B's attestation must not list A's paths. Then fix in `brief.rs::attest` /
  `agents.rs` record base: in place the base is the tree snapshot at B's spawn (or revision) time,
  so paths changed by an accepted item before that snapshot are not in B's diff. If the test shows
  the mismatch comes from a revision round reusing an older `base`, refresh the base on revision in
  place (`agent_base_tree` set at revision start, as the main-only conflict revision W4 does).

## Implementation plan (in place, one coder at a time, order)
- W1 D3: `crates/harness/src/tools/edit.rs`, `crates/harness/tests/tools_files.rs` (one test:
  broken JSON string names the column; parsed non-array keeps the old text), `docs/harness.md`
  (str_replace section).
- W2 D1: `crates/harness/src/shell_guard.rs`, `crates/harness/src/shell_guard/git.rs`,
  `crates/harness/tests/shell_guard.rs` (in place, a reviewer's command beside a new untracked file:
  strike, file kept; worktree mode unchanged), `docs/orchestrator.md#shell-guard-and-restore`.
- W3 D4: `crates/harness/src/tools/agents.rs`, `crates/harness/tests/tools_agents.rs` (a brief
  with an overlap and a missing test target gets one refusal naming both), `docs/orchestrator.md`
  (brief guard lines).
- W4 D5: `crates/harness/src/brief.rs` and/or `crates/harness/src/tools/agents.rs`,
  `crates/harness/tests/brief.rs`, `docs/orchestrator.md` (attestation lines).
- W5 D2: `crates/harness/src/write_ledger.rs` (new), `crates/harness/src/lib.rs`,
  `crates/harness/src/tools/edit.rs` + `crates/harness/src/tools/files.rs` (record calls),
  `crates/harness/src/shell_guard.rs`, `crates/harness/tests/shell_guard.rs` (orchestrator write
  during a reviewer's command: no strike for the reviewer), `docs/orchestrator.md` (replace the
  "orchestrator side" known-gap line), `docs/agent-lessons.md` (mark the 2026-12-10 reviewer
  restore lesson fixed).
- W2 and W5 both touch `shell_guard.rs`: serial by the in-place rule anyway.

## Verification
- `cargo test -p harness --test all <filter>` per item; filters = the new test names
  (`tools_files::`, `shell_guard::`, `tools_agents::`, `brief::`).
- After W5: `cargo test -p harness --test all shell_guard::` and `tools_exec::` whole modules
  (guard regressions).
- Commit per repo rules: branch `YYYY-MM-DD-HHMMSS`, `cargo xtask gate` passes, `cargo xtask merge`.
- Unverified until a live build: G1/G2 in a real in-place thread (an orchestrator `write_file`
  while a reviewer runs `git diff`).

## Outcome
- Done 2026-12-10 in place on main: `8558369` D3, `4cbf466` D1, `969c6e5` D4, `b4e20d1` D5,
  `79d5c38` D2 (unpushed at handover). Drift review: pass (E5: 325 passed, 3 ignored on the touched
  harness modules).
- Filtered runs: `tools_files::` 51, `shell_guard::` 85 (1 ignored), `tools_agents::` 13 / 77,
  `brief::` 24, `tools_exec::` 63; all 0 failed. Full suite not run.
- Deviations: D1 applies to every role in place (the editor-lock holder is not known in `undo`);
  layer 5 (commit) still restores. D5 cause confirmed: a `send_message` revision kept the first
  spawn's `base_tree`; fix re-sets it from the new editor-lock snapshot, so a revision attestation
  covers only the revision delta. D2 agent id = env `SAENGHARNESS_AGENT_NAME`, else `main`; the
  ledger is cleared at a top-level in-place turn start.
- Ceilings: D2 stamps are wall-clock nanos, no cross-process lock (one JSON line append per write);
  shell-command writes of a concurrent agent stay unattributed (D1 keeps them from losing data).
- Pre-commit `check-silent` rejected `write_ledger.rs` `rel.ok()?`; fixed with `// silent-ok:`.
