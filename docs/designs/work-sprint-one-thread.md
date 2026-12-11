# Run a whole sprint in one thread and one merge (`!work now` ▶️ Run all)

Owner 2026-12-11. Status: proposed (revision 3: D2 = A fixed by D2b; step 4 dropped; wrapper commit noted).

## Problem
`▶️ รันทั้งหมด (<sprint>)` ([work-sprint-batch](work-sprint-batch.md)) runs each approval card
through `run_approval` -> `run_group`: one thread, one branch, one commit and one `--no-ff` merge
per parent card. Two parent cards = two threads and two merge shas on the base branch.

The owner wants every parent card of the batch worked in ONE thread and landed as ONE hash on the
base branch.

## What already exists
The automatic poll has this mode: `Work::run_parent_batch(runs)` (W18, `[azdo] batch_parents`,
[daily-work](../daily-work.md) step 3b): one `sync_workspace`, one thread `[WI-<P1> +<n-1>]`, one
branch cut from `origin/<base>`, per parent `open_parent` + `implement(.., batch=Some(earlier))`
with a local commit, a failed parent dropped by `git::discard_uncommitted` (earlier commits kept),
one sync-docs commit, ONE `push_and_merge` (one `--no-ff` merge commit, trailer
`#P1 #c.. #P2 #c..`), then `land` per committed parent (links, `deploying` or Code Review).
Only the sprint batch button does not use it.

## Goals
- ▶️ Run all / ▶️ Resume: every `open` approval card of the batch runs in one thread, on one branch,
  and lands as one merge commit on the base branch (one sha that every card links to).
- Each card's ✏️ edit (title, instructions) still reaches its parent's turn.
- A parent that fails is dropped from the branch; the others still merge (same as W18).
- Deploy gate, Code Review, links, `!work deploy <id>` keep working per child card.
- Survives a restart like today (batch row in the DB).

## Non-Goals
- No change to a single card's ✅ (still its own thread and merge).
- No change to the automatic poll.
- No parallel runs.

## Design
### D1 Batch run = one parent batch
`Work::run_batch(id)` stops calling `run_approval` per card. Instead, under one `poll_lock`:
1. For each approval id in card order: skip a card not `open` (as today), CAS `open -> approved`,
   repaint it, read its parent + children from AzDO (`fetch_by_ids`, same filter as
   `run_approval`: children not closed), `restart_row` each child with `group_id` = parent, build
   one `Run` with `group: Some(GroupEdit { approval, title, instructions })`. A read failure puts
   that card back to `open` and leaves it out (logged, listed in the summary).
2. One `run_parent_batch(runs)` (refactor: it takes `source` = `auto | batch` for logs, and the
   `GroupEdit` of each run reaches `implement` the same way `run_group` passes it today).
3. Judge per card with the existing `batch_outcome` on its child rows; the summary shows
   `✅ k/n merged`, the dropped cards with their reason, and the thread link.

### D2 One hash (decided: A, see D2b)
- **A (default): one merge commit.** The branch keeps one commit per parent (subject per parent,
  so `git log` and blame stay per card) plus the docs commit; the base branch gets ONE
  `--no-ff` merge commit. Every card links the same merge sha; deploy rows use sha = branch tip,
  note = merge sha (as W18). Reuses `run_parent_batch` unchanged.
- **B: one squashed commit.** After the last parent, squash the branch into one commit
  (`git reset --soft origin/<base>` + one commit, subject `WI #P1 +<n-1>: <sprint>`, body = each
  parent's subject and `#P #c..`), then merge as today. One commit sha on the branch and one merge
  sha. Costs: per-card history is lost; a revert of one card is a manual edit; the commit hook runs
  once on the whole diff (a hook-fix round then fixes the whole batch).

### D2b Version bump (owner question 2026-12-11)
The Cost Production pre-commit hook (`cpp-git-guard.sh`) demands `APP_VERSION` = HEAD's + exactly
one patch in every commit.
- A: no conflict. The parents commit one after another on the SAME branch, so P1 bumps
  `x.y.n -> n+1` against `origin/<base>` and P2 bumps `n+1 -> n+2` against P1's commit; the hook
  passes each. The one `--no-ff` merge then carries `n+2`. A conflict on `version.ts` can only
  come from someone else bumping `<base>` while the batch runs: the existing rebase before the merge
  (`git::merge_into_base`, [merge conflict](work-merge-conflict.md)) meets it exactly as a single
  card does today. (Today's per-card runs never conflict either: each card cuts its branch after the
  previous card merged.)
- B is ruled out for this repo: squashing two commits gives one commit with `+2`, which the hook
  rejects (`APP_VERSION must go up by exactly one patch`). B would have to rewrite the version
  back to `+1` after the squash, which changes what each parent shipped.
- So D2 = A.

### D3 Stop semantics
Today a non-clean card stops the batch. In one-thread mode every parent runs in the same turn
sequence, so a failed parent is dropped and the rest continue (W18 rule); the batch ends `done` with
the dropped list, or `stopped` only when nothing committed. `⏹ Stop` while running: the current
parent finishes, later parents are not started, the committed ones still merge (one hash).

### D4 Config
`[azdo] batch_sprint_one_thread` (default `true`; `false` = today's per-card runs). Default in
`config.example.toml`, read as `keys::AZDO_BATCH_SPRINT_ONE_THREAD`.

### D4b Wrapper commit
`run_parent_batch` already commits the wrapper once after its single merge
([work-wrapper-commit](work-wrapper-commit.md) D5, subject `docs(WI-<P1> +<n-1>): ...`), so a
sprint batch gets one wrapper commit too; no extra work.

### D5 Later rounds
Impediment / waiting / Code Review rounds stay per parent (`rerun_group(parent)` in the stored
batch thread, own branch and merge), as W18 does today.

## Implementation plan
1. `work.rs`: extract `approval_run(row) -> Result<Run, String>` from `run_approval` (read, filter,
   restart rows, comments, `GroupEdit`); `run_approval` uses it. Tests: existing `daily_work`
   approval tests stay green.
2. `run_parent_batch`: `source` argument, `GroupEdit` per run reaches `implement` (check
   `prompt` gets the instructions). Test: a batch run with an edited card shows the instruction in
   that parent's prompt only.
3. `run_batch`: with the key on, collect runs (D1) and call `run_parent_batch` once; ⏹ checked
   between parents (new `stop` callback or batch status read in the loop); summary per D3. Tests:
   `daily_work::batch_one_thread_two_cards_one_merge` (one thread, one merge commit, both cards
   linked to the same sha), `batch_one_thread_failed_card_dropped_other_merges`,
   `batch_one_thread_stop_after_first_parent`, `batch_one_thread_key_off_keeps_per_card_runs`.
4. (Dropped: B ruled out by D2b, no squash.)
5. Config key + `config.example.toml` + docs/daily-work.md (sprint batch bullet, step 3b) + README
   row if it names the batch.

## Verification
- `cargo test -p bot --test all daily_work::batch`
- `cargo test -p bot --test all daily_work::two_parents`
- `cargo xtask check-config`
