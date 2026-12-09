# Automatic `!work` loop: one run per parent, one thread and one merge per poll

Owner 2026-12-09 (gate answer to "how does `!work on` differ from `!work now`", items 1 and 3).
Status: implemented (W17 steps 1, W18 steps 2-3, 2026-12-10; `Work::run_parent_batch`, local
commits dropped with `git::discard_uncommitted` rather than `discard_to`, which would also drop the
earlier parents' commits). Feature doc: [daily-work](../daily-work.md). Related:
[work-now-approval](work-now-approval.md) (its D4 "auto loop unchanged" is replaced by this doc).

## Request
1. The automatic loop (`!work on`) works every open child of a parent in one run, like an approved
   `!work now` group (`run_group`), with no approval. The work-hours window, `auto_states`,
   `auto_creator` and the detail triage stay.
3. When one poll picks several parents, the same LLM session keeps working in one thread: after
   parent 1 is done the bot sends parent 2 into the same thread, and so on; only after the last one
   it runs sync-docs, then commit, merge and push to the base branch once.

## Goals
- G1: the automatic loop selects work by parent (an `ApprovalGroup` shape: parent + its open
  children of mine), not one child at a time.
- G2: one poll's selected parents run as one batch: one thread, one LLM session, one branch, one
  merge, one push, one deploy-gate sha.
- G3: one parent's failure never loses the work of the others in the batch.
- G4: everything after the merge (ArtifactLinks, deploy gate, Code Review, Impediment fix rounds,
  thread delete on Done) keeps working, per child.

## Non-Goals
- `!work now` is unchanged: one approval card per parent, one run per approve.
- No change to the deploy gate, the commit message format of a single run, or the sync-docs prompt.
- Impediment fix rounds are not batched: each stays one run for its parent (as today for a group).

## Decisions
- D1 Selection (item 1). `auto_groups` builds groups with the same grouping as
  `approval::approval_groups`, filtered by the auto rule (`pick(cfg, c, false)`: `auto_states`,
  `auto_creator`) plus today's skips (`needs_auto`, pending approval, approved-group rows, handled
  this poll, empty-card skip from W14). A parent with no open child left is skipped. A card with no
  children is its own one-target group (as `!work now` G1 c).
- D2 Settle and rank. Settle stays per parent (`settle_ready`). Rank orders the parents of the
  batch (`rank_batch` on the parent items) when there are 2 or more. `max_cards_per_poll` caps the
  number of **parents** per poll (renamed in docs only; key name unchanged).
- D3 Triage. Per parent, before the batch starts: the W14 empty skip per child, then one
  assessment turn per parent over the parent and all its selected children (`assess_prompt` gets
  the children list). `NOT_READY` parks every child of that parent as `waiting_details` with the
  reason (today's text); the other parents go on. The assessment runs in the batch thread so the
  owner sees it.
- D4 Batch run (item 3). `Work::run_batch(parents: Vec<GroupPlan>)`:
  1. sync workspace once; open one thread named after the first parent (`WI-<P1> +<n-1>`); every
     row of every parent gets `thread_id` = that thread and `group_id` = its own parent id.
  2. branch from `origin/<base>` once, named from the first parent (today's `branch_name` rules).
  3. per parent, in rank order: In Progress write to its children, then one implementation turn in
     the thread (same session; the prompt says earlier parents' changes in the tree are finished
     work and must not be reverted). Then:
     - changes present: **commit locally on the batch branch** (the parent's normal subject and
       `#<P> #<c...>` body), no merge, no push. The hook-fix round applies to that commit.
     - no change / timeout / error / gate that parks: `git::discard_uncommitted` (drops only this
       parent's uncommitted edits; `discard_to` would also drop earlier parents' commits), its rows `failed` or parked exactly as today; next
       parent.
  4. after the last parent, if the branch has at least one commit: one sync-docs turn
     (`sync_docs_turn`), its edits committed as `docs: sync docs (WI #P1, #P2, ...)`; then one
     `merge_into_base` with the trailer `#<P1> #<c..> #<P2> #<c..>`, one push.
  5. ArtifactLinks for every mentioned id to the one merge sha; every committed child row goes to
     `deploying` with that sha (or Code Review when the gate is off); the thread gets one summary.
  Owner note: "do not commit yet" is kept as "do not merge or push yet". Per-parent local commits
  are what lets step 3 drop a failed parent without touching the others (G3); the base branch still
  gets one merge and one push.
- D5 Later rounds. An Impediment on a child: `rerun_group(parent)` as today, in the stored
  (batch) thread, its own branch and merge. `delete_thread_on_done`: the batch thread is deleted
  only when every row that holds it is `done` (generalizes W13's group rule to "rows sharing the
  thread").
- D6 Switch. New key `[azdo] batch_parents = true`. Off: item 1 only, one `run_group` per parent
  (one thread and merge each). Default on.

## Design notes
- `GroupEdit` for an automatic group: `approval = 0`, no title or instructions; logs say
  `source="auto"`. `rerun_group` already falls back to `GroupEdit::default()` with no approved row.
- The "owner group" skip in `auto_groups` (`row.group_id.is_some()`) must now mean "row of an
  approved `!work now` group" (`store.approved_for(group)` is Some), since automatic rows also get
  `group_id`.
- Session growth: one batch is several long turns in one session; the backend's autocompact
  handles it. `impl_timeout` is per turn, not per batch. `poll_lock` is held for the whole batch.
- Deploy gate: all rows of a batch share one sha, so `!work deploy <id>` re-arms the whole batch
  (existing same-sha rule). Bare `!work deploy` queues a new pipeline build of the base branch
  head (commit 1726d12) and needs no change.
- Thread settings: the batch thread is a card thread (`card_job::bind`), so it is locked to
  Direct and in-place (commit 6107d20); one session across parents needs no extra setting.

## Implementation plan
1. W17 (item 1, D1-D3, D6 off-path): `crates/bot/src/work.rs` `auto_groups` builds per-parent
   groups and calls `run_group` (`GroupEdit` default); `assess_prompt` in
   `crates/bot/src/work/prompt.rs` takes the children; owner-group skip by `approved_for`.
   Tests in `crates/bot/tests/daily_work.rs`: two children under one parent run in one run (one
   thread, one commit, both rows `deploying` with one sha); auto filter still skips a wrong
   `auto_states` child; NOT_READY parks every child of the parent; settle per parent; rank orders
   parents; `max_cards_per_poll` caps parents. Update tests that assert one-child-per-run.
2. W18 (item 3, D4-D6): `Work::run_batch` in `crates/bot/src/work.rs` (factor the per-parent
   middle of `run` into a step that returns `Committed | Dropped`, so `run` and `run_batch` share
   it), `git::discard_to` reuse, thread-share delete rule, key `AZDO_BATCH_PARENTS` in
   `config.example.toml`. Tests: two parents in one poll = one thread, two local commits + one docs
   commit, one merge, one push, ArtifactLinks for both parents; parent 2 turn fails = parent 1
   still merged, parent 2 rows `failed`, its edits gone; all parents fail = no merge; key off =
   two separate runs; batch thread deleted only when every row is Done.
3. Docs: `docs/daily-work.md` loop steps, `!work on` help line (`fn help`), this doc's status;
   [work-now-approval](work-now-approval.md) D4 pointer to this doc.

## Verification
- `cargo test -p bot --test all daily_work`
- `cargo fmt -p bot -- --check`
- `cargo clippy -p bot --tests`
- `cargo xtask gate --only check-config`
- `cargo xtask gate --only check-silent`
- `cargo xtask gate --only check-lang`

## Risks
- One batch holds `poll_lock` for several turns: a long batch delays the next poll and `!work now`
  runs until it ends.
- One session across parents can carry assumptions from parent 1 into parent 2; the per-parent
  prompt states the scope again.
- A shared thread mixes several parents' messages; deletion waits for the last Done.
- A bad merge (conflict with base) now fails every parent of the batch at once; the rows go
  `failed` with the merge error, as one run does today.
