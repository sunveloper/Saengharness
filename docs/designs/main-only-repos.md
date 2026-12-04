# Design: main-only repos (patch-land)

Status: built 2026-12-02 (W1 config/resolver, W2 `snapshot_tree`, W3 seed/base_tree/`shell:main_only_commit`,
W4 `merge_branch` patch mode, W5 `merge_main` patch land, W6 hint, W7 docs). As-built reference:
[orchestrator](../orchestrator.md#main-only-repos); deviations under [As built](#as-built).

Owner request 2026-12-02: some repos carry a git hook that accepts commits only on `main`/`master`,
while the orchestrator flow commits on work branches at every step (child worktree branch,
integration branch, then `merge_main`). Every child commit is rejected there, and a hook bypass is
forbidden (`--no-verify`, `core.hooksPath`, `-c`). Owner chose option A (patch-land) at the gate,
2026-12-02.

## Goals
- G1: a repo marked main-only runs the full orchestrator flow (parallel children in their own
  worktrees, reviewer, merge, handover) with exactly one commit, made on `main`/`master` by
  `merge_main`, so the repo's hook runs where it expects to.
- G2: no hook is bypassed and no commit object is created outside `main` (plumbing that writes a
  commit, `commit-tree`, `stash create`, is not used).
- G3: attestation, review and conflict handling keep working on uncommitted changes.
- G4: an unmarked repo whose hook rejects a branch commit gets a refusal that names the fix
  (mark the repo main-only), instead of a retry loop.

## Non-Goals
- Auto-detecting a main-only hook by reading or running hook scripts (unreliable, may execute code).
- Main-only for an `add_repo` extra checkout (refused with a clear message in v1).
- One commit per work item on main (one squash commit per task; per-item history is lost by design).
- Changes for repos not marked main-only: their flow stays bit for bit.

## Design

### D1 Marking a repo
- Config `[orchestrator] main_only_repos = []` (default empty, `keys::ORCHESTRATOR_MAIN_ONLY_REPOS`): each
  entry matches a repo by canonical root path (exact, case-blind on Windows) or by a substring of
  `git remote get-url origin` (case-blind).
- The bot resolves it once per turn for the thread's repo (`bot::orchestrator::main_only(repo,
  settings)`, one resolver) and passes env `SAENGHARNESS_ORCH_MAIN_ONLY=1` to the harness. The harness
  reads it through one function `merge::main_only()`.
- `add_repo` on a checkout that matches an entry: refused `add_repo: <root> is main-only; not
  supported for an extra checkout in v1`.

### D2 Snapshots are trees, not commits
- A state of a worktree = a tree object: `GIT_INDEX_FILE=<tmp> git add -A && git write-tree`
  (temp index, so the worktree's own index is untouched; gitignored files excluded as usual).
  Helper `common::process::snapshot_tree(dir) -> Result<String, String>` (tree sha; temp index in
  the worktree's own git dir). No commit, no ref, no hook.
- Trees live in the shared object DB, so every worktree of the repo can diff and apply them.

### D3 Integration worktree
- `phase::integration_worktree` creates the branch as today (local branch, never committed to,
  never pushed). The orchestrator's tree collects applied patches as uncommitted changes.
- Task records `base_tree` = `snapshot_tree` of the integration tree at task start (equal to HEAD's
  tree) next to `base_sha`.

### D4 Child worktree and base
- `agent {cwd: "new"}`: worktree from the integration HEAD as today, then the integration tree's
  pending diff is applied into it (`git diff --binary <HEAD tree> <integration snapshot> | git apply`),
  so a later item sees earlier merged items. The Notebook agent row stores `base_tree` = that
  integration snapshot.
- The child gets one extra rule line, appended to its rendered brief by `agents::main_only_line`
  only in main-only mode (as built; role assets have no conditional block): `This repo is main-only: never commit or stash; leave
  every change uncommitted in your worktree; your report lists the changed paths.`
- Shell guard: a child `git commit`/`git stash`/`git commit-tree` in main-only mode is refused at
  layer 3 with kind `shell:main_only_commit` (no strike on the first; same ladder as other kinds).

### D5 Attestation and review
- `brief::diff_facts(tree, base)` already takes a tree-ish: pass the row's `base_tree` instead of
  the base commit. It already counts uncommitted and untracked changes.
- Reviewer brief context gets `base tree: <sha>` and the diff command `git diff <base_tree>` (works
  against the uncommitted worktree). Reviewer flow otherwise unchanged.

### D6 `merge_branch {agent}` in main-only mode
1. Refuse when the child has no changes vs `base_tree` (`merge:empty`); the committed-changes
   checks (`merge:child_uncommitted`) are skipped.
2. `child_tree = snapshot_tree(child)`, `pre = snapshot_tree(integration)`.
3. `git diff --binary <base_tree> <child_tree> | git apply --3way --index` in the integration tree
   (`--index` so `--3way` can merge; the integration index is then reset to HEAD with
   `git reset -q` paths only, keeping the worktree, so nothing looks staged).
4. Success: `shell_guard::excuse` the paths (as today), items `merged`, result
   `{merged, mode: "patch", into, files}`, INFO `op=merge mode=patch`.
5. Conflict or apply failure: restore the integration tree to `pre`
   (`git read-tree <pre>` into a temp index + `git checkout-index -a -f`, then delete files that are
   absent from `pre` among the touched paths), items `conflict`, result names the files and the
   revision line: `revision: in your worktree run git diff --binary <base_tree> <integration snapshot>
   | git apply --3way, resolve, leave uncommitted`; the brief's revision sets the row's `base_tree`
   to that integration snapshot. ERROR log with pre, base, child trees and git stderr.

### D7 `merge_main` in main-only mode
1. Same readiness checks as today (items merged or closed, drift review, main checkout on
   main/master and clean).
2. `t = snapshot_tree(integration)`; nothing to land when `t` == HEAD tree of the integration
   branch.
3. Main moved since task start: apply `git diff --binary <integration HEAD tree> <t>` with
   `--3way` into the main checkout; conflict = restore main checkout, refusal `merge_main: conflict
   on <files>`, a coder revision brief resolves it in a new worktree seeded from current main.
4. In the main checkout: `git add -- <changed paths>` then `git commit -m "<task title>"` with
   hooks on. Hook rejection: read its message, `git reset -q` (unstage only, the worktree keeps the
   change), refusal names the hook output; the orchestrator briefs a coder to fix what the hook
   names (in the integration flow), then calls `merge_main` again. Never retried unchanged.
5. Push: solo repo = `git push origin <main>`; non-solo = commit stays local, handover says
   `main committed locally, owner pushes` (no branch exists to push for a PR).
6. `merge_main = ask` card shows the diffstat and says `one commit on main (main-only repo)`;
   `never` refuses as today.
7. Cleanup: the integration worktree and its never-committed branch are removed after the commit
   (its diff vs `t` is empty by then).

### D8 Hint for an unmarked repo (G4)
- After a `run_terminal_command` whose command runs `git commit` and fails, when the repo is not
  main-only and the output mentions a protected branch (`main`/`master`) together with
  `commit`/`branch`/`hook` (case-blind), append one note: `this repo's hook may accept commits only
  on main/master; the owner can add it to [orchestrator] main_only_repos (docs/orchestrator.md#main-only-repos)`.
  For a child the note also says to report it as blocked. Heuristic only: never changes the flow.

## Implementation plan
1. Config + resolver (W1): `config.example.toml` `main_only_repos = []`, `keys::ORCHESTRATOR_MAIN_ONLY_REPOS`,
   `bot::orchestrator::phase::main_only` (matcher `common::repo_identity`), env in `bot::harness`, `harness::tools::merge::main_only()`;
   `docs/config.md`. Tests: resolver table (path match, origin substring, case, no origin) in
   `crates/bot/tests/orchestrator_*.rs`; env passthrough test in `crates/bot/tests/backends.rs`.
2. Snapshot helper (W2): `common::process::snapshot_tree` (`process/capture.rs`). Tests in `crates/common/tests/process_git.rs`: tracked edit, untracked add,
   delete, gitignored skipped, worktree index unchanged after the call.
3. Child seed + base_tree + attestation (W3): `agents.rs` `cwd: "new"` seed, Notebook row
   `base_tree`, `brief::diff_facts` caller, reviewer context line, coder rule line, layer-3 kind
   `shell:main_only_commit` (`shell_guard.rs`, `guidebook::GUARD_ROUTES`). Tests:
   `tools_agents.rs` (seeded worktree sees earlier patch), `brief.rs` (attestation vs tree base),
   `shell_guard.rs` (commit refused in main-only, allowed otherwise).
4. `merge_branch` patch mode (W4): `merge.rs`. Tests in `crates/harness/tests/merge.rs`: clean
   apply, two items touching different files, conflicting items restore `pre` exactly (incl. added
   files removed), empty child refused, non-main-only path unchanged.
5. `merge_main` patch mode (W5): `merge.rs` land path, card text. Tests in `merge.rs`: one commit on
   main with the hook running (test repo with a pre-commit hook that rejects non-main and logs a
   marker), main moved + clean 3-way, main moved + conflict restores main, hook rejection unstages
   and refuses, solo pushes / non-solo does not (bare remote fixture).
6. Hint (W6): `efficiency.rs` or `run.rs` post-result note. Tests: hint on matching failure in an
   unmarked repo, none in a marked repo, none on success.
7. Docs (W7): `docs/orchestrator.md` new section `## Main-only repos`, `assets/roles/orchestrator.md`
   and `role-orchestrator` skill (merge step for main-only), `docs/harness.md` env row.
- Order: W1, W2 parallel; then W3; then W4; then W5; W6 parallel with W3-W5; W7 last.

## Verification commands
- `cargo test -p common --test all process_git`
- `cargo test -p bot --test all orchestrator`
- `cargo test -p bot --test all backends`
- `cargo test -p harness --test all merge`
- `cargo test -p harness --test all tools_agents`
- `cargo test -p harness --test all brief`
- `cargo test -p harness --test all shell_guard`
- `cargo xtask gate --only check-config`
- Manual (owner, optional): a scratch repo with a pre-commit hook `[ "$(git branch --show-current)" = main ] || exit 1`,
  marked in `main_only_repos`, one orchestrator task with two parallel coder items.

## Risks
- Turn-start snapshot of the shell guard sees the integration tree dirty across turns; merged
  paths are excused per turn only. W4 must check that a later turn does not judge the
  uncommitted merged paths as the orchestrator's own edit (test it).
- `git apply --3way` needs the base blobs: present in the shared object DB; a `git gc` between
  snapshot and apply could prune unreferenced trees (default prune grace is 2 weeks; acceptable).
- Binary files: `--binary` diffs required everywhere.
- Lost per-item history: one squash commit per task.
- Line endings: `core.autocrlf` repos may show whole-file diffs on apply; reuse the
  `docs/agent-lessons.md` line-ending lesson in tests.

## As built
- D1: resolver is `bot::orchestrator::phase::main_only`; the matcher is one shared function
  `common::repo_identity::main_only_entry`. The harness cannot read config, so the bot also passes
  the raw entries as `SAENGHARNESS_ORCH_MAIN_ONLY_REPOS` (newline-joined) for `add_repo`. Harness
  callers read the flag via `shell_guard::main_only()` (thread-local test seam, then
  `merge::main_only()`).
- D1 `add_repo` refusal text: `add_repo: <root> is main-only; not supported for an extra checkout in
  v1 (entry `<entry>`) [guard: merge]`.
- D2: the snapshot temp index lives in the repo's own git dir (`rev-parse --absolute-git-dir`,
  `saengharness-snapshot-<pid>-<seq>.index`), env scrubbed, removed also on error.
- D4: seed is `worktree::seed_pending`; a failed seed discards the worktree and its branch and
  refuses the spawn. The coder line is rendered in code (`agents::main_only_line`), not in role
  assets; the reviewer gets `base tree: <sha>; the coder leaves changes uncommitted; diff with git
  diff <sha>`. Layer 3 also refuses an unreadable git subcommand (`git $(echo commit)`), fail closed.
- D6/D7: every patch is written to a temp file (`git diff --binary --output=<tmp>`) and applied
  from it, not piped through stdin. `merge_branch` runs `git apply --3way` (no `--index`). Every
  unstage — the success path, the conflict restore and every `land_patch` restore — is
  `git reset -q -- <patch paths>` (`unstage`), never the whole index, so a path the tree had staged
  before the merge keeps its entry. A hook rejection restores the main checkout to `pre` (worktree
  and index), not only an unstage.
- D7: `merge_main` checks "nothing to land" before the mode switch, so `ask` writes no card. A
  non-solo repo still lands locally on main (no branch push); `next` says `main committed locally,
  owner pushes`. Solo pushes only when main has an upstream.
- Routes (`guidebook::GUARD_ROUTES`): `shell:main_only_commit` (actor `merge_main`), `merge:empty`
  (actor coder), `merge:hook_rejected` (actor coder; the hook-rejection refusal), conflicts reuse
  `merge:conflict`.
- D8: hint in `efficiency::main_only_hint`, called from `LoopGuard::after`; it scans the result's
  decoded `stdout`/`stderr`/`errorMessage` only, never the echoed `command` (which may itself name
  `master`), and that text must name `main`/`master` as a word plus
  `hook|branch|protected|allowed|only` (`commit` alone is not one). One wording for every role (ends
  `A child reports it as blocked.`).
- D3: no `Task.base_tree` field. The integration branch never gets a commit in main-only mode, so
  its `HEAD^{tree}` is the task-start tree; `merge_main` compares and diffs against that instead.
- Plan step 7 env row: `docs/harness.md` has no env table; `SAENGHARNESS_ORCH_MAIN_ONLY` and
  `SAENGHARNESS_ORCH_MAIN_ONLY_REPOS` are documented in `docs/config.md` (`[orchestrator]` keys) and
  [orchestrator](../orchestrator.md#main-only-repos).
- Renames: patches and path lists use `--no-renames` (drift fix W8), so a renamed file shows as a
  delete plus an add and both paths are unstaged and restored. `land_patch` resets the landed paths
  to `HEAD` before `git add -- <paths>`, since `--3way` may already have staged a deletion.
