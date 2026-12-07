# Design: follow the repo's own branch rules (rev 1, approved and built 2026-12-07)

Owner gate 2026-12-07: some repos forbid a direct commit or push on `main` and enforce a
branch-name format with git hooks. The bot does not guard this itself; the repo's hooks are the
guard. The LLM gets the freedom to follow the repo's rules. Item 1 = in-place, item 2 = worktree
(option B: the orchestrator renames a branch and the merge tools follow the real branch name).

## Goals
- G1 In place: edit in the current folder first; at commit time follow the repo's rules and
  hooks (create the required branch with the required name, merge per the repo's rules).
- G2 Worktree: when a repo hook rejects the bot's `YYYY-MM-DD-HHMMSS` branch name, the
  orchestrator renames the branch (child or integration) and every merge tool keeps working.
- G3 Prompts and docs stop stating "commit on main" as the default; the repo's rules come first.

## Non-Goals
- No bot-side protected-main detection, no new guard, no refusal: the repo's hooks are the guard.
- No per-repo `branch_template` config (owner picked rename over template).
- No change to this repo's own rule (`AGENTS.md` in-place exception stays).
- Children still never switch or rename branches (`shell:child_ref_change` unchanged).

## Facts (as built today)
- In place: per-turn line `thread_settings::prompt_line` says `in-place on branch <b>`;
  `assets/skills/role-orchestrator/SKILL.md` "In-place workspace" step 5 and `AGENTS.md` say
  commit on the checked-out branch, main included.
- R7 already lets the top-level turn run `git switch -c <new>` / `checkout -b <new>` with a dirty
  tree (files judged = `diff HEAD <new>` = none), and `full_shell` lets it `switch main` on a clean
  tree and `merge --no-ff`. Push stays behind the `shell:push_in_place` card. So G1 needs text only.
- Worktree names: `orchestrator/phase.rs::integration_worktree` (line ~302) and
  `harness/src/tools/worktree.rs::next_free_name`, both `%Y-%m-%d-%H%M%S`, no config.
- Child branch renamed after spawn: `merge.rs::merge_branch` already follows it (`check:
  "renamed"`, ~line 259). R7 lets the orchestrator `git branch -m <old> <new>` (only main/master
  is refused).
- Integration branch renamed: broken in three places, all compare with the recorded
  `task.work_branch`:
  1. `merge_branch` own-tree check (~line 301): refuses "switch it back to `<want>`".
  2. `merge_main` `prepare` (~line 1166): refuses "not a work tree on `<branch>`", and pushes /
     lands the recorded name.
  3. bot `phase.rs::remove_empty_integration` (~line 359) and the cleanup at ~line 240 run
     `branch -D <recorded>`: the renamed branch is left behind.

## Design
### D1 In-place prompt text (G1, G3)
- `prompt_line` appends one sentence (English, backend prompt):
  `Edit here first. Before you commit, follow this repo's branch rules and hooks: if they forbid commits on <b>, create the branch they require (git switch -c <name>) and merge it the way they require.`
  `<b>` = the checked-out branch; the sentence is added only when `<b>` is `main` or `master`
  (any other branch is already a work branch).
- SKILL "In-place workspace" step 5: "commit at handover per the repo's rules: when they or a hook
  forbid commits on the checked-out branch, create the branch they require first; a push waits for
  the owner's card."
- `assets/prompts/backend_rules.md` in-place exception: same rule in one line.
- Side effect, documented in `docs/orchestrator.md` `## Workspace`: the owner's checkout (and any
  other in-place thread on it) moves to the new branch; the per-turn line reads the branch fresh
  each turn. Switching back to `main` after a merge follows the repo's rules.

### D2 One resolver for the integration branch (G2)
- New `common::orchestrator_turn::live_work_branch(task) -> String`: the current branch of
  `task.work_dir` when it is a named branch not in `PROTECTED_BRANCHES`; else `task.work_branch`.
  Logs INFO `op=orchestrator.branch_renamed old= new= dir=` when they differ.
- Callers: `merge_branch` own-tree check, `merge_main::prepare` (the branch it pushes/lands and
  its work-tree check), bot `phase.rs` integration cleanup (`remove_empty_integration` and the
  failed-store cleanup), and `notebook` handover text that names the branch. No caller reads
  `task.work_branch` directly for git any more (grep check in the review).
- Not rewritten into `turn.json`: the live tree is the truth; a worktree gone or detached falls
  back to the recorded name (today's behaviour).

### D3 Orchestrator rename procedure (G2)
- SKILL "Merge and handover" gets a step: a commit rejected by a repo hook for its branch name
  (child or integration): run `git branch -m <old> <new>` with the name the hook asks for (from
  your own tree; `-C` is not needed, branches are repo-wide), then `send_message` the coder
  `kind: "resume"`-style revision to commit again. `merge_branch`/`merge_main` follow the new name.
- `assets/roles/coder.md`: a commit rejected for the branch name is reported as `Blocked:` with the
  hook's line, never retried under another name (the child cannot rename).
- Guidebook: no new route; `git branch -m` by the orchestrator is already allowed.

## Implementation plan
- W1 (coder, bot+assets+docs): D1. Files: `crates/bot/src/thread_settings.rs` (`prompt_line`),
  `crates/bot/tests/thread_settings.rs` (assert the sentence on `main`, absent on a work branch),
  `assets/skills/role-orchestrator/SKILL.md`, `assets/prompts/backend_rules.md`,
  `docs/orchestrator.md`, `AGENTS.md` line about in-place only if wording conflicts.
- W2 (coder, common+harness+bot): D2 + D3. Files: `crates/common/src/orchestrator_turn.rs`
  (+ test), `crates/harness/src/tools/merge.rs`, `crates/harness/src/tools/notebook.rs`,
  `crates/bot/src/orchestrator/phase.rs`, tests `crates/harness/tests/merge.rs` (integration
  branch renamed: `merge_branch` merges, `merge_main` lands/pushes the new name),
  `crates/bot/tests/orchestrator_phase.rs` (cleanup deletes the renamed branch),
  `assets/skills/role-orchestrator/SKILL.md` (D3 step; W1 then W2, same file, run in order),
  `assets/roles/coder.md`, `docs/orchestrator.md`.
- W1 and W2 share SKILL.md and `docs/orchestrator.md`: run W1 first, W2 after its merge.

## As built (2026-12-07)
- W1 (D1 + D3 text) and W2 (D2) merged. Deviation: `live_work_branch` follows the live branch
  only when the recorded branch no longer exists, so an unrelated switch keeps today's refusals.
  `merge_main`'s approved-merge path also uses it. Docs: [orchestrator](../orchestrator.md#workspace).

## Verification
- `cargo test -p bot --test all thread_settings`
- `cargo test -p common live_work_branch`
- `cargo test -p harness --test all merge`
- `cargo test -p bot --test all orchestrator_phase`
- Manual (optional): a scratch repo with a `pre-commit` hook rejecting `main` and names not
  matching `^feature/`; in-place thread commits on `feature/...`; worktree thread renames and lands.
