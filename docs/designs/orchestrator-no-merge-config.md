# Design: orchestrator merge without `merge_command` / `worktree_root`

Owner 2026-11-27: the bot serves every repo (Rust, Python, TypeScript, ...); a global
`merge_command = "cargo xtask merge {branch}"` / `worktree_root = "C:/1/_Rust/saengharness-wt"`
binds every repo to this one. Remove both keys; the flow is fixed, git-only, repo-agnostic.
Supersedes the key part of [orchestrator-merge-main](orchestrator-merge-main.md) (D1 root, D3 step 3).

## Goals
- No per-repo setting in `[orchestrator]`: `merge_main` (`ask|auto|never`) stays the only merge key.
- Integration worktree location derived from the repo alone.
- `merge_main` step 3 = plain git that works in any repo, does what `cargo xtask merge` did that
  matters for any repo: `--no-ff` merge, push main when it tracks a remote, delete branch +
  worktree (+ remote branch when one exists).
- Existing `config.toml` loses both keys at boot (no stale value left that nothing reads).

## Non-Goals
- Per-repo override tables or a repo-side `.saengharness.toml` (owner rejected B/C).
- Running repo scripts (`cargo xtask merge`, npm scripts) from the bot. The repo's own git hooks
  (pre-commit, pre-push) still run, since plain `git` triggers them.
- Changing `cargo xtask merge` / `cargo xtask worktree` (owner's manual tools for this repo).
- MM.1, MM.4-MM.6 (separate TODO items).

## Design
### D1 integration worktree location (fixed)
- `<repo parent>/<repo dir name>-wt/<branch>`, `branch` = local `YYYY-MM-DD-HHMMSS` (today's ""
  default, now the only form). Same convention the worktree guard message already names
  (`../<repo>-wt/<branch>`).
- This repo: `C:/1/_Rust/Saengharness-wt/<branch>` (not `saengharness-wt`). AGENTS.md's
  `../saengharness-wt` rule governs branches an agent cuts by hand / `cargo xtask worktree`; the bot's
  integration worktree is the bot's own. Both are worktrees of one repo, so `cargo xtask merge`,
  hooks and `git worktree list` work on either.

### D3 step 3, merge in the main checkout (fixed)
Preconditions unchanged (items merged/closed, drift passed, clean trees, main checkout on
main/master, catch-up merge done, `ask` approval matches `branch`+`head`). Then, in the main
checkout, each as an argv list through `common::process` git helpers:
1. `git merge --no-ff --no-edit <branch>`. Fail: `git merge --abort` when MERGE_HEAD exists;
   result `failed`, main untouched (as today).
2. Verify `<head>` is an ancestor of `HEAD` (as today).
3. Push only when main has an upstream (`git rev-parse --abbrev-ref --symbolic-full-name
   <main>@{u}` succeeds): `git push <remote> <main>` (remote from the upstream; the repo's
   pre-push hook decides). No upstream: skip, `pushed: "no upstream"`.
   Push failure: merge stays on local main (never reset: hard to undo, owner data); result
   `merged_unpushed` with the push error tail, ERROR log, handover `main = merged_unpushed`
   telling the owner to push by hand. Resolves MM.2's "main changed but reported failed".
4. Cleanup (always now, no custom-command branch): `git worktree remove <work_dir>`,
   `git branch -d <branch>`, and `git push <remote> --delete <branch>` only when
   `refs/remotes/<remote>/<branch>` exists. Each failure collected in `cleanup` + WARN, never
   fails the merge (as today).
5. Record `merge_done.json`, clear `task.work_dir/work_branch` (as today).
- Push uses the bot's env scrub (`GitOpts { scrub_env: true }`) and a timeout (120 s push,
  60 s others), never a shell string.

### Config migration
- `config.example.toml`: delete both keys and their comments.
- `common::config::keys`: delete `ORCHESTRATOR_MERGE_COMMAND`, `ORCHESTRATOR_WORKTREE_ROOT`.
- Boot: retired-key removal (same mechanism as `bot::profiles::migrate_flat` / the retired-key
  list) drops `[orchestrator] merge_command` and `worktree_root` from `config.toml`; INFO
  `op=config.retire key=... had_value=true|false` (value not logged, it is a path/command).

### Code removed
- `harness::tools::merge`: `MERGE_COMMAND_ENV`, `merge_argv`, `run_argv` (MM.3 dies with it),
  the `command` param of `merge_main`; `shlex` dep dropped if no other user.
- `bot::harness`: `ORCH_MERGE_COMMAND_ENV` and its `orchestrator_env` entry.
- `bot::backends::Backends::orchestrator_worktree_root`, the jobs trait method + impl,
  `orchestrator::phase::on_owner_turn_in` `worktree_root` param.

### Handover outcomes
`Handover.main`: `merged` | `merged_unpushed` | `owner` (never / keep branch / failed) — new value
`merged_unpushed`; notebook handover text and the bot's handover card render it.

## Implementation plan
One coder item (files overlap: one merge.rs/phase.rs flow), then reviewer.
1. W1 config + phase: remove keys/env/getter/param; fixed D1 root; boot retire of both keys.
   Files: `config.example.toml`, `crates/common/src/config/keys.rs` (or where keys live),
   `crates/common/tests/config_getters.rs`, `crates/bot/src/backends.rs`, `crates/bot/src/jobs.rs`,
   `crates/bot/src/harness.rs`, `crates/bot/src/orchestrator/phase.rs`,
   `crates/bot/tests/orchestrator_phase.rs`, retired-key migration file + its test, `src/main.rs`
   if the call is new.
   Tests: config getters no longer list the keys; phase test default root only; migration test
   (file with both keys loses them, other `[orchestrator]` keys kept).
2. W1 merge flow: D3 step 3 as above. Files: `crates/harness/src/tools/merge.rs`,
   `crates/harness/src/tools/notebook.rs` (`merged_unpushed`), `crates/harness/tests/merge.rs`,
   `crates/harness/Cargo.toml` (shlex), `tests/smoke_orchestrator_merge.rs` (env_remove line).
   Tests (temp repos with a bare `origin`): merge + push lands on origin main, remote branch
   deleted; no upstream = merged, no push; rejecting pre-push hook = `merged_unpushed`, local
   main keeps the merge; conflict in step 1 = aborted, main untouched.
3. W1 docs: `docs/config.md` `[orchestrator]` row, `docs/orchestrator.md` (phase, merge and
   handover, seams), design
   `orchestrator-merge-main.md` "superseded by" note, `TODO.md` tick/close MM.2, MM.3.

## Verification
- `cargo test -p harness --test all merge::`
- `cargo test -p harness --test all notebook::`
- `cargo test -p bot --test all orchestrator_phase::`
- `cargo test -p common --test all config_getters::`
- migration test: `cargo test -p bot --test all <migration module>::`
- `cargo xtask check-config`
- grep: `rg -n "merge_command|worktree_root|MERGE_COMMAND" crates src config.example.toml` = only
  the retire list and docs history.
