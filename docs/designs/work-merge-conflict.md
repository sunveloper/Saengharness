# Merge conflict handling (`!work`, `merge_into_base`)

Owner 2026-12-10. Status: implemented (2026-12-10). Deviations: `has_markers` reads the files (no `git grep`); the
D2 loop lives in `Work::conflict_fix` and, once fixed, `merge_into_base` runs again (its rebase is a
no-op); `rebase_abort` also switches the clone back to `<base>`; the retry of a rejected base push is
inside `merge_into_base`; the row note is `merge: merge conflict: <files> (<reason>)` (the existing
`merge: ` prefix of every merge failure is kept).

## Today
- `work/git.rs::merge_into_base(dir, base, name, trailer)`: `fetch origin <base>`, `switch -C <base>
  origin/<base>`, `merge --no-ff`; a failure = `merge --abort`, `Err`.
- `Work::push_and_merge` (work.rs): the feature branch is pushed first, then the merge; `Err` =
  ERROR `work: merge failed`, thread line `❌ merge เข้า <base> ไม่สำเร็จ ... ต้องแก้ conflict เอง`,
  every row `failed` (note `merge: ..`). Batch: one conflict fails every committed parent.
- docs/daily-work.md Flow step 11: "The bot never resolves conflicts."
- Cause in practice: `origin/<base>` moved between `cut_branch` and the merge (a human push, or
  another card's merge while a long turn ran).

## Goals
- A conflict that git can avoid by replaying the branch on the new base never fails the card.
- A real textual conflict gets one bounded LLM fix attempt on the feature branch, judged by git
  (no markers left) and the repo's own hooks, before it fails the card.
- Never lose work: the pushed feature branch stays recoverable at every exit.
- Every step logs `op=... key=value` (repo logging rules).

## Non-Goals
- No force push to the base branch, no rewrite of the base branch.
- No conflict fix in the base branch's working copy (fix happens on the feature branch only).
- No semantic-conflict detection (build/test after merge): the repo's hooks are the only judge.
- No change to the deploy gate, links or states after a successful merge.
- No `!work merge <WI id>` re-merge of a card that already failed on a conflict (owner
  2026-12-10, rejected): the owner asks the LLM in the card's thread to rebase, fix and merge the
  pushed branch; AzDO links/state and the store row are then not updated by the bot.

## Design
### D1. Rebase before merge (always)
`git::merge_into_base` becomes two steps:
1. `fetch origin <base>`; `switch <name>`; `rebase origin/<base>`.
   - Clean rebase, branch unchanged (base did not move): go on.
   - Clean rebase, branch rewritten: `push --force-with-lease=<name>:<pushed sha> origin <name>`
     (own feature branch only; the bot cut it). INFO `work: branch rebased`.
   - Rebase stops on conflict: keep the rebase in progress for D2 (`Err(Conflict{files})`).
2. `switch -C <base> origin/<base>`, `merge --no-ff -m <message> <name>`, `push origin <base>`.
   After D1 the merge cannot conflict; a rejected push (base moved again in the gap) retries D1
   once, then fails as today.
- New `git.rs` result type: `MergeError::{Conflict{files: Vec<String>}, Other(String)}`;
  `files` = `git diff --name-only --diff-filter=U`.

### D2. LLM fix rounds on conflict (`[azdo] conflict_fix_rounds`, `AZDO_CONFLICT_FIX_ROUNDS`)
- Default 1, range 0..3; 0 = today's behaviour (abort, fail).
- Thread line `🔀 merge conflict กับ <base> — ให้ LLM แก้ (รอบ n/m)` (`t!`), files listed.
- Turn prompt `prompt::conflict_fix_prompt(base, branch, files)` (English): the rebase is stopped
  on these files; resolve every conflict keeping both sides' intent, remove all markers,
  `git add` the files, do not run `rebase --continue`, do not commit, do not touch other files;
  reply with one line per file on what was kept.
- After the turn the bot checks (fixed argv, no shell):
  - `git diff --name-only --diff-filter=U` empty, and `git grep -n -e '^<<<<<<< ' -e '^>>>>>>> '
    -- <files>` finds nothing;
  - `GIT_EDITOR=true git rebase --continue` succeeds (the repo's `pre-commit`/`commit-msg` hooks
    run on each replayed commit; a hook rejection counts as a failed round).
  - A rebase that stops again on a later commit = next round, until rounds are spent.
- Pass: force-with-lease push of the branch, then D1 step 2 (merge). INFO `work: conflict fixed`.
- Fail (turn error/timeout, markers left, hooks reject, rounds spent): `rebase --abort` (branch
  back to its pushed tip), clone back on `<base>`, rows `failed` with note
  `merge conflict: <files>`, thread line as today plus the file list. ERROR `work: conflict fix
  failed` with `files`, `round`, `reason`.

### D3. Batch
- One batch branch = one rebase. A conflict fix covers every committed parent at once; a failure
  fails every committed parent (as today).

### D4. Safety rails
- Before D1: `is_clean` on the clone; dirty = fail as today (never `reset`).
- `--force-with-lease=<name>:<pushed sha>`: a branch someone else pushed to is never overwritten.
- The bot never touches `<base>` except the final `merge --no-ff` + `push`.

## Alternatives considered
- C. Park the card (`waiting_answer`) with buttons (retry merge / LLM fix / human): more UI, the
  owner must act on each conflict; can be added later on top of D2's failure path.
- Merge `origin/<base>` into the feature branch instead of rebase: no force push, but adds a merge
  commit per conflict and the hooks see one big commit; rebase keeps the one-commit-per-card shape
  the commit links and the `#P #c` trailer rely on.

## Implementation plan
1. `work/git.rs`: `rebase_onto_base`, `conflicted_files`, `has_markers`, `rebase_continue`,
   `rebase_abort`, `push_force_with_lease`; `merge_into_base` uses them; `MergeError`.
   Tests in `crates/bot/tests/daily_work.rs` with a temp bare origin: base moved without
   overlap = merged after rebase; overlapping edit = `Conflict{files}`; abort leaves the branch tip.
2. `work.rs::push_and_merge`: D2 loop (`conflict_fix_rounds`), messages, notes, logs; batch path
   shares the call. Tests: fake host turn that resolves the file = merged; turn that leaves
   markers = failed with note `merge conflict: ..`.
3. `work/prompt.rs::conflict_fix_prompt` + unit test (names files, forbids commit/continue).
4. Config: `config.example.toml` `[azdo] conflict_fix_rounds = 1`, `keys::AZDO_CONFLICT_FIX_ROUNDS`,
   `Config::from_settings` clamp 0..3.
5. Docs: docs/daily-work.md Flow step 11, Settings, Log lines, Prompts; `!work help` text if it
   lists merge behaviour.

## Verification
- `cargo test -p bot --test all daily_work`
- the prompt test lives in `crates/bot/tests/daily_work.rs` (covered by the line above)
- `cargo xtask check-config`
