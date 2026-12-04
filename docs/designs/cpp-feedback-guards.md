# cpp feedback: guard, merge and worktree fixes

Source: `!feedback` export `feedback-cpp-20261201-1439.md`, rows `#16`-`#70` (repo `cpp`, non-solo,
Node/TypeScript, build `v2026.12.01.072052`). Verdicts per row: [llm-feedback-triage](../llm-feedback-triage.md)
item 28. Code refs checked on `main` `01f7b250`.

## Goals
- G1 A nested linked worktree (`.worktrees/x/`) is never a write, a strike or a restore target; a
  restore never overwrites a file someone else changed after the call (#21 #45 #50).
- G2 `merge_branch` / `merge_main {repo}` only merge into the task's integration branch (#46), and
  follow a child branch renamed after spawn (#18).
- G3 A coder's `git rebase --continue|--skip` on its own branch completes; files the rebase brings
  in from the base are not restored (#47 #52 #53 #54).
- G4 Under `[orchestrator] full_shell` the orchestrator may `git checkout|switch <existing branch>`
  on a clean tree (#16 #22 #45).
- G5 A revision brief keeps the item's earlier write scope (#20 #34).
- G6 `role_guide` names every valid guard kind and maps raw git words to their kind (#24 #27 #30
  #33 #54); the `agent` cwd refusal for another repo's worktree points at `add_repo` (#49); the edit
  tool says when `replacements` is a non-JSON string (#62).
- G7 A new child worktree gets the main checkout's gitignored dependency dirs (`node_modules/`) at
  once, by link, with no install step (#19 #35 #51 #55 #57 #63 #66 #67). Owner gate 2026-12-01:
  "fastest, least strict".
- G8 Child prompt text: a brief that states the owner's commit order beats the child's global
  commit gate (#31 #48 #64); the orchestrator skill never briefs a coder to switch, rename, merge
  elsewhere or run `git -C <other>`, and orders "commit, then rebase" (#17 #23 #25 #26 #28 #29 #32
  #58 #59); the reviewer skill allows a read-only `cd`/`git -C` (#70).

## Non-Goals
- #44 push of `main` in a non-solo repo stays refused for every role (design
  [unattended-run](unattended-run.md) D1); the refusal already names the route (push the work
  branch, the owner lands it). Changing it is an owner call (triage "Owner call").
- `git symbolic-ref HEAD` stays on the hard list; only its route label changes (W2).
- cpp's own scripts and tests (#36-#40 #42 #65), rows covered by DONE items (#41 #43 #56 #69), by
  design (#59 #60 #68) or wrong premise (#45 `branch -d`, #61).
- An install command per repo (`.worktreeprepare`): slower than a link; not built.

## Design

### D1 nested worktrees and concurrent edits (W1)
- `shell_guard/git.rs::snapshot`: drop an untracked entry that is the root of a linked worktree
  (path in `git worktree list --porcelain`, or holds a `.git` file); `tree_changes`: skip mode
  `160000` (gitlink) entries; `changed`: skip any path under such a root.
- Restore compare-and-swap: before a layer-4/turn-end restore writes a path, re-hash it; when it no
  longer equals the post-call content the guard judged, skip it and log
  `op=shell_guard.restore skipped=changed_since path=...` (WARN). Never overwrite it.

### D2 rebase continue (W1)
- `Snap.own_ref`: `symbolic-ref -q HEAD`, else the `head-name` file of `rebase-merge/` or
  `rebase-apply/`. Every `own` use (`after_call`, `adopt_outside`, `turn_end`, `trusted_tips`) reads
  `own_ref`; `branch` stays for `move_head_back`.
- `git::targets` runs in `before_call` too; `after_call` unions both, so the `onto` of a rebase
  that finished in this call still excuses brought-in paths.
- `state_line`: "restored" names how (`restored to pre-call content`).

### D3 orchestrator checkout/switch (W1 layer 4, W2 layer 3)
- `r7.rs` `checkout`/`switch` arms: role orchestrator, `full_shell` on, target is an existing local
  branch (no `-b`/`-B`/`-c`/`-C`/`--orphan`/`--detach`, no pathspec), `git status --porcelain`
  empty: no hit.
- `shell_guard.rs` ~944: the `full_shell` brought-in excusal no longer needs `is_main(post.branch)`;
  a HEAD move to a tip known at turn start is excused.
- `policy_guard::refusal_action`: `symbolic-ref` maps to its own kind
  `shell:symbolic_ref` (owner only), not `shell:force_push`; add the route to `guidebook.rs`.

### D4 merge target and renamed branch (W3)
- Own tree: `task.work_branch` non-empty requires `into == work_branch`, else refuse
  `merge:target` naming both. Empty `work_branch` (the thread's repo was already on a work branch,
  or the integration add failed): the first `notebook plan` of the task records the current branch
  of the turn's cwd as the notebook's `into_branch`; `merge_branch` requires `into == into_branch`
  (refined 2026-12-01 at brief time: refusing every empty case would break a thread the owner put
  on a work branch).
- Extra checkout: `add_repo` records the checkout's current branch in `repos.json` (new map
  `branch`); `merge_branch` and `merge_main {repo}` require current == recorded, else refuse
  `merge:target` ("switch back to `<b>` or call `add_repo` again").
- Renamed child branch: `MergeBranch::merge` takes `child.branch` from `worktree::facts` when it
  differs from `plan.branch`, logs INFO `op=merge_branch renamed old=.. new=..`, and the notebook
  row's branch is updated so `cleanup_agent` removes the right one.

### D5 brief scope, role_guide, cwd hint, edit error (W4)
- `revision`/`resume` with the same `work_item`: effective `files.write` = stored globs ∪ new
  globs (`Brief::merge_scope` in `brief.rs`, called in `agents.rs` next to `fill_from`). A revision
  cannot narrow scope (accepted cost).
- `role_guide`: an unknown action lists every `GUARD_ROUTES` kind with its `what`; aliases map raw
  git words (`checkout`, `switch`, `branch`, `rebase`, `rebase --continue`, `commit`, `push`,
  `merge`, `-C`) to their kinds and answer for those kinds.
- `agents.rs` spawn guard: the "belongs to another repo" refusal adds "if the owner approved that
  checkout, call `add_repo {path: <root>}` first" when the caller has `add_repo`.
- `check_replacements`: a `replacements` string that is not a JSON array says so.

### D6 dependency links in a new worktree (W5)
- `.worktreeinclude` entry ending in `/` = a directory to LINK (junction on Windows, symlink
  elsewhere) from the main checkout into the new worktree. Linked only when the source is a real
  directory, the entry is gitignored (`git check-ignore`) and the destination does not exist;
  otherwise WARN `op=worktree.include link_skipped reason=..`. File entries keep copy semantics.
  `copy_includes` does it, so its three callers need no change.
- Unlink before every remove: `common::worktree_include::unlink_links(wt)` removes each link the
  list names (the link itself, never its target) and verifies `!exists`; a failure keeps the
  worktree (`Outcome::Kept`, ERROR log). Called before `git worktree remove` in
  `worktree_gc::try_remove`, `bot::orchestrator::phase` (~129), `bot::lead::worktree` (~239),
  `xtask/src/merge.rs` (~180, ~220). Reason: incident 2026-10-23 (`docs/worktrees.md`).
- Gotcha kept in docs: a shell `git worktree remove` by hand must unlink first.

### D7 prompt text (W6)
- `assets/prompts/sub_agent_rules.md` Precedence: a brief that states the owner's order to commit
  overrides the Commits gate, for commit only; push, merge and branch switch stay the caller's.
- `assets/skills/role-orchestrator/SKILL.md`: never brief a coder to switch, rename a branch,
  merge into another checkout or run `git -C <other>`, run those yourself; write the owner's commit
  order in `constraints`; order "commit, then rebase".
- `assets/skills/role-reviewer/SKILL.md`: tool `cwd` preferred; a read-only `cd` or `git -C` is
  not refused.

## Implementation plan
| Item | Files | Tests |
|---|---|---|
| W1 D1 D2 D3-layer4 | `crates/harness/src/shell_guard.rs`, `crates/harness/src/shell_guard/git.rs` | `crates/harness/tests/shell_guard.rs`: nested worktree add/remove = no strike; restore skips a file changed after the call; conflicted rebase then `--continue` = no violation, base files kept; orchestrator switch to a turn-start tip excused |
| W2 D3-layer3 | `crates/common/src/rule_hook/r7.rs`, `crates/harness/src/policy_guard.rs`, `crates/common/src/policy/guidebook.rs` | `crates/common/tests/rule_hook_r7.rs`: orchestrator full_shell checkout/switch existing branch clean = none; dirty or `-b` or child = hit |
| W3 D4 | `crates/harness/src/tools/merge.rs`, `crates/harness/src/tools/notebook.rs` | `crates/harness/tests/merge.rs`: wrong branch refused (own tree, extra checkout); renamed branch merges; update the two extra-checkout tests |
| W4 D5 | `crates/harness/src/brief.rs`, `crates/harness/src/tools/agents.rs`, `crates/harness/src/tools/role_guide.rs`, `crates/harness/src/tools/edit.rs` (or `tools/mod.rs`) | `crates/harness/tests/brief.rs`, `roles.rs`, `tools_agents.rs`, `tools_files.rs` |
| W5 D6 | `crates/common/src/worktree_include.rs`, `crates/common/src/worktree_gc.rs`, `crates/bot/src/orchestrator/phase.rs`, `crates/bot/src/lead/worktree.rs`, `xtask/src/merge.rs`, `docs/worktrees.md` | `crates/common/tests/worktree_include.rs`, `worktree_gc.rs`: link made, non-ignored skipped, unlink keeps the target, failed unlink keeps the worktree |
| W6 D7 | the three `assets/` files | `crates/bot/tests/session_rules.rs` text pin |

Items have disjoint files and run in parallel. Shared docs (`docs/orchestrator.md`,
`docs/harness.md`, `docs/lead.md`, triage, `TODO.md`) are updated by the orchestrator on the
integration branch after the merges.

## Verification
- W1 `cargo test -p harness --test all shell_guard`
- W2 `cargo test -p common --test all rule_hook_r7`
- W3 `cargo test -p harness --test all merge`
- W4 `cargo test -p harness --test all brief roles tools_agents tools_files` (one filter per run)
- W5 `cargo test -p common --test all worktree_include worktree_gc`; `cargo test -p bot --test all
  orchestrator_phase lead_worktree`; `cargo test -p xtask merge`
- W6 `cargo test -p bot --test all session_rules`
- Every item: `cargo clippy -p <pkg>` no new warnings.
