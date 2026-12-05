# Worktree and branch lifecycle (orchestrator tasks)

Status: draft 2026-11-28. Owner report: merged worktrees and branches were not removed when asked,
and a new worktree + branch appeared "at turn end".

## Evidence (traced 2026-11-28 on `fcbd9e0`)
- Guard false positive (confirmed). `crates/common/src/rule_hook/r7.rs:851-855`: for `git branch`
  with a destructive flag, `names.len() == 1 && is_main(&branch())` counts as deleting main. That
  holds only for a rename/copy of the current branch (`-m/-M/-c/-C <new>`). For `-d/-D/-f <name>`,
  the name is the target. So `git branch -d <child>` run from the main checkout was refused as
  "deletes main": `orchestrator/violations-*.jsonl` 2026-11-27T20:09:51Z, layer 3, `paths:
  ["main"]`, strike 1. The test row `(O, "git branch -D other", &[], false)` passes only because
  its fake git reports no current branch.
- No child cleanup anywhere (confirmed):
  - `merge_branch` (`crates/harness/src/tools/merge.rs`, success path ~`:185`) merges and returns.
  - `notebook close` (`tools/notebook.rs:1476`) only sets `status: closed`.
  - `merge_main` (`merge.rs:653-689`) removes the integration worktree and branch only.
  - Result: 14 child worktrees and branches piled up in `C:/1/_Rust/saengharness-wt/` in one thread.
- The new worktree is made by the bot, at the start of a turn (confirmed). An owner message on an
  `idle` task runs `phase::on_owner_turn_in` (`crates/bot/src/jobs.rs:1622`), which calls
  `integration_worktree` (`crates/bot/src/orchestrator/phase.rs:149-180`). That adds `<repo
  parent>/<repo dir>-wt/<YYYY-MM-DD-HHMMSS>` for every new task when the repo is on main, even a
  question-only turn. Log: `14:05:37 orchestrator: integration worktree created ...
  branch=2026-11-28-140536`.
- An abandoned task leaks its integration worktree (confirmed). `remove_empty_integration`
  (`phase.rs:183`) runs only from `on_turn_end` on a handover (`phase.rs:393`). Example:
  `2026-11-28-012832` was created 01:28:34 for thread `TH25`. That thread was
  deleted (03:29, HTTP 404) and its task never closed. `Event::ThreadDelete`
  (`crates/bot/src/lifecycle.rs:1114`) closes gates only.
- Two worktree roots: the bot uses `<repo>-wt/`. Children went to `../saengharness-wt/` per AGENTS.md.
  Nothing tracks the second root.
- Orchestrator behavior (confirmed, this thread): after strike 1 it never retried from a non-main
  tree. The next handover said "may be left, not checked".

## Goals
- G1: a child's worktree and branch are removed once its branch is merged and its tree is clean,
  without the orchestrator running git by hand.
- G2: an integration worktree exists only while its task has work in it. A question-only turn, an
  abandoned task or a deleted thread leaves nothing behind.
- G3: anything that cannot be removed safely (unmerged, dirty, locked) is kept and named to the
  owner at handover or on the close notice. It is never forced.
- G4: `git branch -d <other>` from a main checkout is allowed; deleting or renaming main stays
  refused.

## Non-Goals
- Lead lanes (`crates/bot/src/lead/worktree.rs`). They already have their own `remove`.
- `cargo xtask merge` / `cargo xtask worktree` (repo-specific, owner-run, already clean up).
- Deleting plain (non-worktree) dirs or files under the roots. Example: the empty
  `saengharness-wt/2026-11-24-091713` is left alone.
- Remote branches of children. Children never push (R7).

## Design

### Safety rule (one function, every caller)
`common::worktree_gc::try_remove(main_dir, wt, branch, into) -> Removed | Kept{reason}`. It removes
only when all of these hold:
- `wt` is a registered worktree of `main_dir`.
- `wt` is not `main_dir` and not the caller's own tree.
- `branch` is not `main`/`master`.
- `git -C wt status --porcelain` is empty (untracked files included).
- `branch` is an ancestor of `into` (`merge-base --is-ancestor`).
- No live reference holds it: a `turn.json` `work_dir` of an open task in any session, a
  Notebook agent row that is not `closed`, or (drift fix D-LR) any session's
  `agents/*/agent.json` `cwd` unless that agent's Notebook row is `closed`. A `cwd: "new"` child
  of a non-orchestrator thread has no row, so it is held by its `agent.json` alone, and stays held
  after it ends (safe side: kept, shown as a leftover, owner removes it). A later TTL or close
  hook could free it.

Steps: `git worktree remove <wt>` (never `--force`) from `main_dir`, then `git branch -d <branch>`
(never `-D`) in the tree where `into` is checked out (else `main_dir`), since `branch -d` judges
merged-ness against that tree's HEAD. INFO `worktree: removed {dir, branch, into}`; WARN
`worktree: kept {dir, branch, reason, next: "left for the owner"}` (as built: no `by` field).

### Children (harness)
- `merge_branch` success: `try_remove(child wt, child branch, into = integration HEAD)`. On
  `Removed`, the agent row becomes `closed` with `worktree: ""`, since a merged agent owns only
  accepted items. The result gains `cleanup: {removed | kept: reason}`.
- `notebook close {agent}`: the same `try_remove` (into = the integration HEAD). An unmerged
  branch is kept, and the result says so.
- `notebook handover`: sweeps every agent row of the task with a worktree, plus every registered
  worktree under the `<repo>-wt` root that is merged into main and has no live reference. That
  orphan sweep catches older leaks such as `2026-11-28-012832`. The handover record gains
  `leftovers: [{dir, branch, reason}]`, and `phase::branch_notice` lists them for the owner.
- D-W2: `agent {cwd: "new"}`. The harness itself runs `git worktree add <repo>-wt/<YYYY-MM-DD-HHMMSS>
  -b <same> HEAD` from the caller's tree and copies the includes (as today). It records the row,
  then starts the child. One root, no shell vcs for the orchestrator. An explicit `cwd` path stays
  valid.

### Integration worktree (bot)
- Owner turn: `ensure` instead of create-on-idle. In any phase, a task with no live `work_dir` on
  a repo that is on main gets one. Today this happens only on `idle`.
- Every orchestrator turn end (not only handover): `remove_empty_integration` runs when the
  Notebook has no item. The branch has no commit of its own and the tree is clean, so a
  question-only turn leaves nothing. `work_dir`/`work_branch` are cleared in `turn.json`, and the
  next owner turn ensures a fresh one.
- `Event::ThreadDelete` and a boot check of open tasks whose channel is gone: close the task. That
  means archive files, `remove_empty_integration`, and `try_remove` for each agent row. Unmerged
  work is kept, with an ERROR log naming dir and branch.

### Guard fix (common)
In `r7.rs` (the `"branch"` arm at `:851`), the single-name-means-current rule applies only when a
rename/copy flag (`-m -M -c -C`, `--move --copy`) is present. `-d/-D/--delete` and `-f/--force`
check only their named targets against main.

### Config
`[orchestrator] worktree_cleanup = true` (`keys::ORCHESTRATOR_WORKTREE_CLEANUP`). Off means
nothing is removed automatically and every candidate is reported as `kept: cleanup off`.

## Decisions (owner may change on approve)
- D-W1: remove a child at `merge_branch` (recommended) vs only at handover.
- D-W2: the harness creates child worktrees (`cwd: "new"`, recommended) vs the orchestrator keeps
  running `git worktree add`.
- D-W3: drop an empty integration worktree at every turn end and re-create it on the next owner
  turn (recommended) vs create it lazily on the first write child (cwd would change mid-turn).
- D-W4: the orphan sweep covers only `<repo>-wt` plus Notebook-recorded paths (recommended) vs
  every registered worktree of the repo.

## Refinements at implementation (2026-11-28, after approve)
- Shared helpers live in `common::worktree_gc` (P2) so harness and bot agree:
  - `main_worktree(dir)` (the first `worktree list` entry)
  - `wt_root(main_dir)` = `<main_dir parent>/<main_dir name>-wt`, always computed from the main
    worktree. A root computed from an integration tree gave the stray empty dir
    `Saengharness-wt/Saengharness-wt`.
  - `notebook_rows(session_dir)` (loose JSON read of `orchestrator/notebook.json` agent rows)
  - `live_refs(sessions_root)`
  - `CLEANUP_ENV = "SAENGHARNESS_WORKTREE_CLEANUP"`
- `Handover.leftovers: Vec<String>` (`<dir> <branch>: <reason>`) is added in
  `common::orchestrator_turn` (P2). The harness writes it (P3) and the bot renders it (P5).
- Orphan sweep race: another thread may have just run `git worktree add` for a child and not yet
  recorded its Notebook row. A fresh branch with no commit is an ancestor of main, so it looks
  merged. The orphan sweep therefore skips a worktree whose dir is younger than 15 minutes.
  Notebook-recorded rows have no age floor.
- A deleted thread is seen two ways: `Event::ThreadDelete`, and a catch-up read that answers
  HTTP 404 `Unknown Channel` (the 2026-11-28 case: thread `TH25` was gone while
  the bot was down). Both close the task the same way. There is no separate boot scan.
- `cwd: "new"` picks the next free `YYYY-MM-DD-HHMMSS` name, adding one second at a time, when two
  children start in the same second. Only that format passes this repo's `check-branch`.
  The check then `worktree add` is not atomic: on `already exists` (a concurrent spawn took the
  name) `add_free_name` retries with the next free name strictly after the failed one, 5 attempts
  in all, INFO `op=worktree.name_retry name=.. attempt=N`; then the usual refusal.

- Found while building (2026-11-28, confirmed): `merge_branch` into the integration tree while a
  read-only child (reviewer) runs in that same tree. The child's turn-end tree diff (layer 4)
  blamed the merged files on the child, which got strike 1 + quarantine. The restore then wrote the
  pre-merge content of `r7.rs` and `rule_hook_r7.rs` back into the integration tree's worktree and
  index while `HEAD` kept the merge. Fix (P3, drift fix D-WL): `merge_branch` and the cleanup
  (`notebook close`, handover) refuse while any running child of this session works in the target
  tree, and name the children to wait for. The orchestrator's own shell `git commit` /
  `git branch -d` in that tree is not covered: wait for every read-only child first
  (agent-lessons 2026-11-28, hit a second time).
- Same family (traced, not yet hit): a layer-5 ref check of a child call strikes a ref deleted
  during that call that the command did not name, unless the ref is checked out in a sibling.
  Every automatic `branch -d` (this design, `merge_main`, `cargo xtask merge`) would strike any
  child running at that moment, in any thread. Fix (P7): `outside_reason` gains `deleted_merged`.
  It applies to a ref gone after the call whose old tip is an ancestor of a ref still present.
  No work is lost, so the deletion is WARN-kept, not judged.
- Item ownership: `notebook.rs` (including the `cwd: "new"` hint text) belongs to P3. The
  role-orchestrator skill text belongs to P4.

## Implementation plan
1. P1 guard fix, `crates/common/src/rule_hook/r7.rs`. Tests in
   `crates/common/tests/rule_hook_r7.rs` (current branch = main):
   - `branch -d feat` allowed
   - `branch -D feat` allowed
   - `branch -f feat x` allowed
   - `branch -d main` refused
   - `branch -m new` refused
   - `branch -M old new` with old = main refused
2. P2 `crates/common/src/worktree_gc.rs` (`try_remove`, live-reference scan). Tests in
   `crates/common/tests/worktree_gc.rs` with temp repos: merged+clean removed; dirty, untracked,
   unmerged, main, own tree and live-referenced kept with a reason.
3. P3 harness children, `crates/harness/src/tools/merge.rs` and `tools/notebook.rs`: merge_branch
   cleanup and auto-close, close cleanup, handover sweep + `leftovers`. Tests in
   `crates/harness/tests/merge.rs` and `notebook.rs`.
4. P4 harness `cwd: "new"`, `crates/harness/src/tools/agents.rs` and `tools/worktree.rs`. Tests in
   `crates/harness/tests/tools_agents.rs` and `tools_worktree.rs`.
5. P5 bot integration lifecycle: `crates/bot/src/orchestrator/phase.rs` (ensure, per-turn
   removal, close on delete), `crates/bot/src/jobs.rs` (turn-end call), `crates/bot/src/lifecycle.rs`
   (ThreadDelete, catch-up 404; no boot scan, see Refinements), `branch_notice` leftovers. Tests in
   `crates/bot/tests/orchestrator_phase.rs`.
6. P6 config key (`config.example.toml`, `crates/common/src/config/keys.rs`). Docs:
   `docs/orchestrator.md#phase`, `#merge-and-handover`, `docs/harness.md#sub-agents`,
   `docs/worktrees.md`, and `assets/skills/role-orchestrator/SKILL.md`
   (handover reads `leftovers`; worktrees via `cwd: "new"`).

Order: P1 and P2 run in parallel. P3 and P4 depend on P2. P5 depends on P2. P6 comes last.
Estimate about 10 h.

## Verification
- `cargo test -p common --test all rule_hook_r7`
- `cargo test -p common --test all worktree_gc`
- `cargo test -p harness --test all merge`
- `cargo test -p harness --test all notebook`
- `cargo test -p harness --test all tools_agents`
- `cargo test -p harness --test all tools_worktree`
- `cargo test -p bot --test all orchestrator_phase`
- Manual: after the next orchestrator task, `git worktree list` shows main only, plus any kept
  `leftovers` named in the handover.
