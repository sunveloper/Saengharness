# Design: a child runs reset/stash/checkout/rebase on its own branch

Owner request 2026-11-27, gate answer B: `merge_main` (already on branch 2026-11-27-212122) plus a
child (`coder`, `writer`) may run `reset`, `stash`, `checkout`, `rebase` on its own branch; `main`
stays forbidden; no force-push. Base: branch `2026-11-27-212122` (merge_main work, not yet on main).

## Evidence (traced 2026-11-27)
- `crates/common/src/rule_hook/r7.rs` `git_hit` (~604-700):
  - child `switch|pull|rebase` refused outright, except `rebase --abort` (line ~688).
  - child `checkout <ref>` / `checkout -b` refused ("never switches branches", ~719).
  - `stash`, `reset --hard|--merge|--keep`, `checkout -- <paths>` are not refused for a child:
    judged by the files they change (class matrix only).
  - `merge|pull|rebase|cherry-pick|am|revert` while on main refused for every role; `reset` on
    main is not.
- `crates/harness/src/shell_guard.rs` `after_call` + `undo`: layer 4/5 judges every path a
  command changed against the brief write scope. A child `git merge <ref>` that brings in the
  other side's files outside `files.write` is undone as layer 5 ("outside the write scope ...,
  and the commit changed it"). Seen this session: agent-1 strike 2, committing the merge of
  `2026-11-27-204151` (22 out-of-scope paths). So `merge` allowed by R7 (branch 195651) is still
  unusable in practice whenever the target ref touches files outside the brief scope; the same
  would hit `rebase <ref>` and `reset --hard <ref>`.
- Children never push (R7 `push` refused for a child); no change needed for force-push.

## Goals
- G1 A child may run on its own non-main branch, in its own worktree (no `-C`/`--git-dir`/
  `--work-tree`/`GIT_*` env/`cd` redirect, as the merge rule already demands):
  `rebase <ref>`, `rebase --continue|--skip|--abort`, `reset [--soft|--mixed|--hard|--keep|--merge]
  [<ref>]`, `stash [push|pop|apply|drop|list|show]`, `checkout [<ref>] -- <paths>`,
  `checkout <ref> <paths>` (file restore), `merge <ref>` (already allowed).
- G2 Content a merge/rebase/reset brings in unchanged from the target ref is not judged against the
  child's write scope (it is reviewed content from another branch). Content the child authors
  (conflict resolutions, new edits) is still judged.
- G3 Still refused for every role: `merge|pull|rebase|cherry-pick|am|revert|reset` that moves
  `main`/`master` (current branch is main), and any push to main. Still refused for a child: any
  `push` (so no force-push), `switch`, `checkout <branch>` / `checkout -b` (leaving its branch),
  `pull`, `branch -D|-d|-m|-f` of another branch, `worktree remove`.

## Non-Goals
- No change for top-level roles (orchestrator) beyond G3's `reset` on main.
- No interactive rebase (`-i`, needs an editor): refused for a child (it would hang).
- No change to `merge_main` / `merge_branch`.

## Design
- D1 R7 (`r7.rs` `git_hit`):
  - Add `reset` to the "on main" refusal list (every role) when it names a target or
    `--hard|--merge|--keep` (a plain `git reset` unstage stays allowed).
  - Child `rebase`: allowed when not on main, not redirected (`redirected`/`env_redirected`/`moved`,
    same as merge) and not `-i|--interactive|--exec|-x`; then judged by files as today
    (`HEAD...<ref>`; `--continue|--skip|--abort` judged by `git diff --name-only HEAD`).
  - Child `checkout`: a branch switch stays refused; `checkout <commit> -- <paths>` and
    `checkout <ref> <path>...` (positional after a commit that are paths) are file restores.
  - `reset`, `stash` keep the existing file-based judgement; add the redirect refusal for a child
    (same `redirected || env_redirected || moved` test) so they cannot touch another checkout.
  - Refusal reason strings stay machine-greppable and name the rule.
- D2 Brought-in content excusal (`harness::shell_guard`, layers 4-5):
  - In `after_call`, when HEAD moved and the command was a child `git merge|rebase|reset` (or the
    post state has `MERGE_HEAD`/`rebase-merge`/`rebase-apply`), compute the target commit set T:
    `MERGE_HEAD`, the ref named in the command (`merge <ref>`, `rebase <ref>`, `reset <ref>`),
    `rebase-merge/onto` / `rebase-apply/onto`.
  - A denied path p is excused when its post content (worktree blob, or post HEAD blob when
    clean) equals `git rev-parse <t>:p` for some t in T, or p is absent in both (deleted on the
    target side). Everything else stays judged and undone as today.
  - Same rule at turn end (`turn_end`): record T per command in the `TurnGuard` so the turn-end
    diff excuses the same paths (reuse the `EXCUSED` map via `excuse(root, paths)`).
  - Log INFO `policy: brought-in paths excused {op, role, target, paths}`.
  - ponytail: a child can launder an out-of-scope edit only by making it identical to the target
    ref's content, which is reviewed content already; ceiling accepted.
- D3 Docs and role text: `assets/roles/coder.md` and `writer.md` Boundaries line lists what is
  allowed/refused (G1/G3); `assets/skills/role-orchestrator/SKILL.md` conflict step says the coder
  may `git merge`/`git rebase` the integration branch on its own branch;
  `docs/orchestrator.md` §Shell guard and restore (layer 3 list, layer 4/5 excusal);
  `crates/common/src/policy.rs` `enforced_by` text if it lists child git refusals.

## Implementation plan
1. W1 R7 (`crates/common/src/rule_hook/r7.rs`, tests `crates/common/tests/rule_hook_r7.rs`):
   tests first for each G1 command allowed on a child branch, each G3 command refused, redirected
   variants refused, `rebase -i` refused, `reset --hard x` on main refused for orchestrator.
2. W2 excusal (`crates/harness/src/shell_guard.rs`, `crates/harness/src/shell_guard/git.rs`,
   tests `crates/harness/tests/shell_guard.rs`): real temp repo; coder scope `docs/a.md`;
   `git merge other` bringing `src/x.rs` is not undone; a conflict resolution in `src/x.rs`
   differing from both sides is undone; `git rebase other` and `git reset --hard other` same;
   turn-end check agrees.
3. W3 docs + role text (D3); smoke row in `docs/smoke-checks.md` (next free S11 number) for a real
   harness run where a scripted coder merges an integration branch that touches out-of-scope files.
W1 and W2 touch disjoint files and run in parallel; W3 after both (docs reflect final behaviour).

## As built (drift review 2026-11-27, pass with nits)
- Stricter than D2: a brought-in target is trusted only when it is an ancestor of a branch tip
  recorded at turn start (`refs/heads` minus the current branch, `refs/remotes`); guard git calls run
  with `GIT_NO_REPLACE_OBJECTS=1`; a child's change to `refs/heads` (other than its branch),
  `refs/remotes` or `refs/replace` is a layer-5 violation, restored per call and at turn end
  (`shell_guard::ref_violation`, `git::restore_refs`). Reason: review found self-minted-commit
  laundering within and across turns, and via `git replace`.
- R7 also refuses for a child: ref creation (`branch <name>`, `worktree add`, `update-ref`,
  `symbolic-ref`, `fetch` with `:` or a local path), remote edits, config writes, `-c remote.*|url.*|
  core.worktree|include*|alias.*`, and any redirected (-C/GIT_*/cd) non-read-only command.
- Turn-end excusal reuses `shell_guard::excuse` per call instead of recording T in `TurnGuard`.
- R7 refuses every `git worktree remove` for a child (`shell:child_ref_change`, any target); the
  orchestrator is refused only for the run's own tree (CG.1 closed).
- CG.3 closed: a child's plain `git fetch [origin]` (`shell_guard::plain_origin_fetch`: one
  segment, flags `-q -v -p --prune --no-tags --progress` only, no source, no refspec) that creates or fast-forwards `refs/remotes/origin/*` (old
  value an ancestor of new) is exempt from the layer-5 ref check (INFO `op=shell_guard.ref_exempt
  ref old new reason=fetch_ff`, baseline updated); a non-ff move, a delete, any `refs/heads` move,
  a fetch from `.`/a path/another remote or with a refspec, a compound command, or a fetch that
  moves local main stays judged (a forged `refs/remotes/origin/main` would excuse a later main
  move via `git::main_pushed`). Rewriting origin's URL/refspec first is refused by R7 and the
  Vcs class on `.git/config`.
  Plain fetch is therefore allowed as G1 intends.
- CG.4 closed (no hole): `update-ref refs/heads/<own> <minted>` skips the ref check, but layer 5
  `tree_diff` judges the moved HEAD's paths; test
  `an_own_branch_update_ref_to_a_minted_denied_path_is_judged`.
- Open nits: TODO.md CG.2.

## Verification
- `cargo test -p common --test all rule_hook_r7::` and `rule_hook::`
- `cargo test -p harness --test all shell_guard::` and `policy_guard::`
- Commit hook `cargo xtask gate`.
- Optional smoke: `cargo test -p saengharness --test all smoke_r7_child_merge:: -- --ignored`.
