# Orchestrator git open: git writes exempt, full_shell = approve everything

Status: draft 2026-12-06, awaiting owner approval. Owner answer (gate 2026-12-06):
1. a file write that comes from a git command is exempt;
2. `[orchestrator] full_shell` default true, and true = everything approved, no exception;
3. everything else stays as today.

Current rules: [orchestrator.md "Shell guard and restore"](../orchestrator.md#shell-guard-and-restore).

## Goals
- G1: with `full_shell = true`, a `git` command the orchestrator runs is never refused or restored
  for the file classes it changes (`source`, `test`, `script`, `build`, `schema`, `ci`,
  `frontend_asset`, `vcs`, `agent_state`, `secret`). Examples: `git reset --hard`,
  `git checkout -- <f>`, `git restore`, `git stash pop`, `git commit`, `git merge`, `git rebase`,
  `git apply`, `git clean`, `git cherry-pick`, `git revert`.
- G2: with `full_shell = true`, every hit that today carries an approval `kind` runs at once:
  no card, no `[NO_DECISION]`, no strike. This covers `shell:deploy`, `shell:force_push`,
  `shell:push_main`, `shell:push_main_non_solo`, `shell:main_rewrite`, `shell:symbolic_ref`, and
  `shell:full_shell_form` (`cd` + git, `GIT_*` env, `-c`, alias, `xargs|find` + git, `send-pack`).
- G3: `full_shell` stays one config key, default `true` (as today); `false` = today's guards, unchanged.

## Non-goals (item 3: unchanged)
- Non-git shell writes to code classes (`>`, `sed -i`, `cp`, `rm`, an interpreter one-liner) stay
  refused for the orchestrator. Writes through file tools stay refused too.
- Child roles (scout/coder/reviewer/writer) keep every guard they have today.
- `merge_branch` / `merge_main` / notebook / handover rules and the worktree guard are unchanged.
- Rule hook R6 stays unchanged; R4/R5 are already skipped under full_shell.

## Design
### D1 git writes exempt (G1)
- Layer 3 (`common::rule_hook::r7`, `shell_write_hit_full`): when the role is orchestrator and the
  command (after wrapper strip and `bash -c` recursion) is a `git` invocation, no class hit is
  returned for the paths it would change. Non-git segments of a chained command
  (`git ... && sed -i ...`) are still judged.
- Layers 4-5 (`harness::shell_guard` `judge_call`, restore): a call whose every segment is
  `git` under full_shell skips restore and strike for code-class changes. It logs INFO
  `op=orchestrator.full_shell what=git_write paths=[..]` with up to 20 paths, and `more=<n>` for the rest.
- Mixed call (git + non-git): judged as today. Only the non-git part's changes can be restored.
  To attribute changes, compare pre/post snapshots per segment when that is cheap. Otherwise the
  whole call is judged as today, and the role text says to run git alone in its own call.

### D2 full_shell = approve all (G2)
- `shell_guard::ask_key` / `run.rs` dispatch: when `full_shell` is on and the refusal has a
  `kind`, return run-now (as `Granted`, no card, no header). Log INFO
  `op=orchestrator.full_shell decision=auto kind=<kind> cmd=<redacted 200>`.
- `bypass_approval_wait` no longer matters for shell kinds under full_shell. It still covers
  other approval cards (tools).
- The remote-main restore (`remote_main_violation`, layer 5) is skipped under full_shell, because a
  non-solo main move is now allowed.

### D3 prompt text
- `assets/roles/orchestrator.md` `[guard: shell]` line and `assets/skills/role-orchestrator/SKILL.md`
  "Shell and git": rewrite them for full_shell on. git runs freely, including force push,
  reset main and the word deploy. Only non-git shell writes to code classes are refused. Run git
  in its own call, not chained with a non-git write. When full_shell is off: today's text.
- `config.example.toml` `full_shell` comment: state "true = every orchestrator git command and
  every approval kind runs with no card".

## Risks (owner accepts by approving)
- The orchestrator can change code without a coder or reviewer: `git apply <patch it wrote as a
  docs/unknown file>`, `git checkout <ref> -- src/...`, or `git stash pop` can all land code in its tree.
- Irreversible commands run with no card: force push to main, `reset --hard` main,
  `filter-branch`, `branch -D`. The repo rule "Owner only: `cargo xtask deploy`" (AGENTS.md) is
  then kept by prompt only, with no guard.
- A model mistake costs commits for good. Recovery is `git reflog` on the local clone only; a
  force-pushed remote has no reflog.

## Implementation plan
1. W1 (coder): D1 + D2 in `crates/common/src/rule_hook/r7.rs`, `crates/harness/src/shell_guard.rs`,
   `crates/harness/src/shell_guard/git.rs`, `crates/harness/src/run.rs` (dispatch ask). Tests
   `crates/common/tests/rule_hook_r7*.rs` (`full_shell_*`) and `crates/harness/tests` (`shell_guard`,
   `--test rule_hook`). Cases: `git reset --hard` on a code file runs and is not restored;
   `git apply` is exempt; `sed -i src/x.rs` is still refused; `git commit && sed -i src/x.rs` judges the sed;
   the kinds deploy/force_push/main_rewrite/full_shell_form run with no ask; full_shell off gives today's result.
2. W2 (coder, after W1, same files are disjoint): D3 text in `assets/roles/orchestrator.md`,
   `assets/skills/role-orchestrator/SKILL.md`, `config.example.toml`, `docs/orchestrator.md`
   (Shell guard section), plus the role prompt tests that pin these lines.
3. Drift review, merge_main.

## Verification
- `cargo test -q -p common --test all -- rule_hook_r7` (or the crate's target holding r7 tests)
- `cargo test -q -p harness --test all -- shell_guard` and `cargo test -q -p harness --test rule_hook`
- `cargo test -q -p harness --test all -- roles system_prompt`
