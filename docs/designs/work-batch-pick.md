# Design: pick which cards a sprint batch runs (`!work now` summary)

Owner 2026-12-11. Status: implemented (2026-12-11; extra column `cards` holds the per-card bug counts).

## Problem
The `!work now` sprint summary (`azdo_work_batches`, design `work-sprint-batch.md`) has one
button, `▶️ Run all (<sprint>)`. It runs every open approval card of the sprint (since
`10b0537` as one parent batch: one thread, one merge, design `work-sprint-one-thread.md`).
An approval card is one parent (PBI) with its children, and a parent's children mix Bug and
Task/Backlog items. The owner wants to run only the Bug cards, or to pick the cards to run
together.

## Facts the design rests on
- Batch row: `approval_ids` (one per parent, card order), `status` open/running/stopping/
  paused/stopped/finished/superseded. Approval row: `parent_id`, `child_ids` (JSON),
  `instructions` (the ✏️ edit).
- `prompt::is_bug(item)` = `work_item_type` contains `bug` (case-insensitive); child types are
  known when `!work now` builds the groups (`ApprovalGroup.children: Vec<WorkItem>`).
- `run_batch` / `run_batch_one_thread` walk `approval_ids`, skip any approval not `open`.
- Discord: a message may carry a select menu (max 25 options, `components::multi_select`) and
  buttons; a select change is an interaction like a button.

## Goals
- G1 One button `🐞 Bug only (<n>)`: runs, in the same one-thread batch, only the Bug
  children of every open card; parents with no Bug child are skipped. A card whose parent is a
  Bug counts all its children as bugs and runs them all (owner 2026-12-11). Shown only when
  the sprint has at least one bug and at least one non-bug child.
- G2 A multi-select `Pick cards to run…` listing the open approval cards (`WI #<parent> <title>
  · <bugs> bug / <n>`); after picking, `▶️ Run selected (<k>)` runs those cards only, together
  in one thread / one merge (one-thread mode) or one by one (per-card mode).
- G3 Cards not run stay `open` on their own approval card (✅ still works) and in the summary;
  the summary's `▶️ Run all` / `▶️ Resume` then runs what is left.

## Non-Goals
- Picking single children inside a card (use ✏️ on the approval card, or a per-child pick later).
- A Bug filter for the auto poll or for a single ✅.
- Mixing cards from two sprints in one run.

## Design
### D1 Stored selection
New column `azdo_work_batches.selected TEXT` (JSON approval ids, NULL = all) and
`child_filter TEXT` (NULL = all children, `bug` = Bug only). Written by the select / Bug
button, cleared when the run ends (finished/stopped), so a later Run all starts from all.

### D2 Run
`run_batch` and `run_batch_one_thread` take the approval list from `selected` (else all) and,
with `child_filter = bug`, narrow each approval's children to Bug items before building its
`Run` (types from the same AzDO fetch `approval_run` already does). A parent left with zero
children is skipped (INFO `work: batch card skipped reason="no bug child"`) and stays `open`.
Only the approvals that actually ran move to `approved`; a Bug-only run of a parent whose other
children remain sets that approval back to `open` with the ran children removed from
`child_ids` (so ✅ later runs only the rest).

### D3 Buttons and repaint
Open summary: row 1 = multi-select (open cards, ≤25; more: the first 25 and a note); row 2 =
`▶️ Run all`, `🐞 Bug only (<n>)` (when G1 holds), `▶️ Run selected (<k>)` (disabled while
nothing is picked). Picking only stores `selected` and repaints the count. Running and after:
as today (⏹ / ▶️ Resume); the status line names the mode (`all`, `bug only`, `<k> selected`).
Text via `t!(th, en)`; custom ids `saengharness:work:batch:{pick|bugs|runsel}:<id>`.

### D4 Bug count
`!work now` already holds each group's children with their type: store the per-approval Bug
count in the summary lines (`· 2 bug`) and the select labels; the button count = sum.

### D5 Config
No new key: the buttons only add choices; `batch_sprint_one_thread` still decides one thread
vs. per card.

## Implementation plan
1. Schema migration (two columns), `Batch` fields, store setters; tests in `daily_work::batch`.
2. `approval.rs`: select + buttons + status line, custom id parse; render tests.
3. `work.rs`: interaction handlers (pick, bugs, runsel), `run_batch*` honour `selected` /
   `child_filter`, approval back to `open` with remaining children; tests:
   `bug_only_runs_only_bug_children`, `bug_only_skips_parent_without_bug`,
   `run_selected_runs_only_picked_cards`, `unpicked_cards_stay_open`,
   `bug_only_leaves_other_children_on_the_card`.
4. Docs: `docs/daily-work.md` (`!work now` summary), this design's status.

## Verification
`cargo test -p bot --test all daily_work`, `cargo xtask gate --only check-lang`.

## As built (drift review 2026-12-11)
- A third column `cards` (JSON per-approval bug/child counts) joins `selected` and
  `child_filter` in the migration.
- The select lists the first 25 open cards; the "and N more" note from D3 is not shown yet
  (sprints so far have at most a handful of parents). Cards past 25 still run via Run all.
- ⏹ / stop clears `child_filter`, so ▶️ Resume after a Bug-only stop runs all children (D1).
