# Commit and push the wrapper repo after a card merges (`!work`)

Owner 2026-12-11 (gate answer C). Status: approved and built 2026-12-11 (`[azdo] commit_wrapper`).

## Problem
A card thread's workspace is the wrapper repo (`[azdo] docs_path`, e.g. `C:/1/CPP`); the code repo
(`repo_path`) sits inside it. The sync-docs turn and the implementation turn edit wrapper docs
(`docs/`, `_PBI/`, `README.md`), but the bot commits and merges only the code repo. The wrapper
edits stay uncommitted on its `main`, pile up across cards (2026-12-11: 7 files from four cards)
and are committed by hand.

## Goals
- After a card (or group, or parent batch) merges into the code repo's base, the bot commits the
  wrapper changes that card made and pushes the wrapper's branch.
- Only the card's own wrapper files are staged (never `git add -A`; wrapper rule).
- The wrapper's own hooks run (never `--no-verify`); a rejection gets the same hook-fix round as the
  code commit.
- A failure never undoes the code merge: it is reported in the thread and logged.

## Non-Goals
- No commit of the wrapper when the card did not merge (failed, parked, dropped).
- No branch strategy for the wrapper beyond "commit on its current branch, pull --rebase, push"
  (the CPP wrapper commits on `main` only).
- No other nested repos (Bruno) in this change.

## Design
### D1 Which files belong to the card
Source of truth = the session's write ledger (`<session>/write_ledger.jsonl`, harness
`write_ledger`): every `write_file`/`str_replace` records `{root, path, agent, ...}`. The card's
wrapper files = ledger entries whose `root` is the wrapper root, written since the card's turn 0
started (timestamp), intersected with `git status --porcelain` of the wrapper (still changed now).
Shell edits are not in the ledger: a file the shell changed is picked up only when the
ledger also lists it. Files changed in the wrapper but not in the ledger are left alone and listed
in the thread (`⚠️ wrapper files not committed (not written by this card): ...`).

### D2 When
As built: called from `report_run` (single card / group) and once after the batch's land loop
(not inside `land` itself), after a successful merge + push of the code repo, before
the thread summary: `Work::commit_wrapper(run, thread)`.
1. `docs_path` empty or equal to `repo_path`: skip.
2. Files from D1; none: INFO `work: wrapper commit skipped reason="no files"`.
3. `git pull --rebase --autostash` on the wrapper's current branch (wrapper rule "pull if behind").
4. `git add -- <files>`; commit subject `docs(WI-<P>): <card title>` (Conventional Commits; the CPP
   guard checks the subject), body `#P #c..` + the code merge sha.
5. Hook rejection: one hook-fix turn in the thread (same `commit_with_hooks` loop, `dir` = wrapper),
   then retry once.
6. `git push` of the branch (plain push; failure = WARN + thread line, no retry loop).
Thread line `📝 wrapper: <sha7> · <n> files pushed` or the failure.

### D3 Config
`[azdo] commit_wrapper` (default `true`; `false` = today's behaviour). `config.example.toml`,
`keys::AZDO_COMMIT_WRAPPER`.

### D4 Restart safety
Runs inside the card's `work-card` busy hold (added the same day in b079eb4, after WI-403794), so an
update swap waits for it.

### D5 Batch / group
A group or parent batch commits the wrapper once after its single merge, files = union of the
ledger since the batch started; subject `docs(WI-<P1> +<n-1>): <title of P1>`.

## Implementation plan
1. `work/git.rs`: `commit_paths(dir, paths, subject, body)`, `pull_rebase(dir)`, `push_current(dir)`
   + tests on a temp repo with a bare remote.
2. Ledger reader `work::wrapper_files(session_dir, wrapper_root, since, status)` (pure over the
   ledger text + porcelain lines) + tests.
3. `Work::commit_wrapper` wired after the merge in `land` / `run_parent_batch`; hook-fix reuse;
   config key. Tests in `daily_work`: card that edits a wrapper doc gets a wrapper commit pushed
   to the bare remote; a foreign wrapper change stays uncommitted and is listed; key off = no
   commit; a rejected wrapper hook does not undo the code merge.
4. Docs: docs/daily-work.md (new step after 8/8b + `[azdo]` key bullet). docs/config.md and the
   README list no per-key `[azdo]` settings, so they were left unchanged.

## Verification
- `cargo test -p bot --test all daily_work::wrapper`
- `cargo test -p bot --test all work_wrapper` (unit tests: ledger, porcelain, git helpers)
- `cargo xtask check-config`

## Addendum 2026-12-11: owner turns after merge

Owner gate A. A card thread stays open after its merge; an owner-typed turn there may write wrapper docs
(incident: card 404721, README.md and docs/traps.md left uncommitted). After such a turn
(`TurnKind::Owner`, not error, `sessions.is_card`) `jobs.rs` spawns `Work::commit_wrapper_after_owner_turn`
(`work.rs`) under `busy::hold("work-card")`, never blocking delivery. Files = ledger entries with
`stamp >=` the turn start (unix nanos, `wrapper::now_nanos()`) intersected with `git status`; same
key `[azdo] commit_wrapper`. Only when every `thread_rows` row is `deploying`/`codes_review`/`done`;
else INFO `work: wrapper commit skipped reason="card not merged"`. Subject `docs(WI-<first id>): <title>`
(`+n` for several rows), body `code merge <sha9>` (no `#id` mention since 2026-12-11, work-parent-link addendum) when a deploying row's `note` is a
sha. The tail (pull --rebase, hooks, push, thread line) is shared with the merge path
(`commit_wrapper_files`). Tests: `daily_work::wrapper::owner_turn_*`, `commit_wrapper_off_skips_owner_turn`.
