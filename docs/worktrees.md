# Agent worktrees (one branch per task)

Layout: `C:\1\_Rust\saengharness-wt\<branch>`, one per branch (`git worktree add
../saengharness-wt/<branch> -b <branch> origin/main` from the main checkout).
Shortcut (2026-11-25): `cargo xtask worktree [<branch>]` in the main checkout does that add and
copies `.dev/config.toml` + `.dev/config.local.toml` ([worktree](dev-scripts.md#worktree)).

- Every code change (owner, 2026-10-26): branch `YYYY-MM-DD-HHMMSS` in its own worktree; the
  main checkout `F:\1\_Rust\Saengharness` stays on `main` (owner's view; never `git switch`
  there). Commit + `git push -u origin <branch>` in the worktree.
- Always merge on completion (owner, 2026-12-09), in the main checkout: `cargo xtask merge <branch>`
  ([merge](dev-scripts.md#merge)): pull, `merge --no-ff`, push main, then deletes the remote
  branch, the worktree (refused while its `.dev` is a link, see below) and the local branch.
  Never leave any branch or worktree other than `main` once the task is done.
  Hooks: [check-branch](dev-scripts.md#check-branch).

- Shared target, automatic (2026-10-24): machine file `C:\1\_Rust\saengharness-wt\.cargo\config.toml`
  (outside every repo; cargo reads parent dirs' `.cargo/config.toml`) =
  `[build]` `target-dir = "../Saengharness/target"`, `incremental = false`. Deps compile once
  on disk for every worktree; no env needed. Verify from a worktree:
  `cargo metadata --format-version 1 --no-deps` `target_directory` =
  `C:\1\_Rust\saengharness-wt\../Saengharness/target`. New machine: recreate the file.
- Moved checkout (2026-11-05, confirmed): the main checkout is now `F:\1\_Rust\Saengharness`,
  worktrees `F:\1\_Rust\saengharness-wt\<branch>`; the `C:` paths above are pre-move. No
  `F:\1\_Rust\saengharness-wt\.cargo\config.toml` exists, so each worktree builds its own `target\`
  (881 MB after the first build); delete it with the worktree. Shared target
  again = that machine file with `target-dir = "../Saengharness/target"` (outside the repo:
  the owner's call).
- Cargo locks the shared target dir, so parallel worktree builds run one at a time
  (`Blocking waiting for file lock on build directory`); expected, not a hang.

- Shared target gotcha: crates using `env!("CARGO_MANIFEST_DIR")` (xtask `util.rs`, smokes) keep
  the path of whichever checkout built them last. After a worktree is removed, `cargo xtask`
  fails `fatal: cannot change to 'C:\1\_Rust\saengharness-wt\...'`; fix: `touch xtask/src/main.rs`
  and rerun from the main checkout.

## Orchestrator worktrees (2026-11-28)
- The bot makes an orchestrator task's integration worktree at `<main checkout parent>/<main
  checkout dir name>-wt/<YYYY-MM-DD-HHMMSS>` (this repo: `C:\1\_Rust\Saengharness-wt\`). That
  is a second root next to `saengharness-wt\` (agents and `cargo xtask worktree`). Children made
  with `agent {cwd: "new"}` land in the same `-wt` root.
- Automatic cleanup ([worktree lifecycle](designs/worktree-lifecycle.md),
  `common::worktree_gc::try_remove`): `git worktree remove` + `git branch -d`, never forced. It
  removes only a merged, clean worktree (untracked files count as dirty) that no open task,
  open Notebook row or sub-agent `agent.json` `cwd` (any thread, unless that agent's row is
  `closed`) references. A finished sub-agent of a non-orchestrator thread has no row to close,
  so its worktree stays: remove it by hand (`git worktree remove` + `git branch -d`) once merged.
  It runs at:
  - `merge_branch` and `notebook close` (the child)
  - the handover (the child rows, plus an orphan sweep of the `-wt` root, entries older than
    15 min)
  - every turn end with no Notebook item (the empty integration worktree)
  - a deleted thread (the whole task)
- Anything kept is named in the handover's `leftovers` and in the bot's close notice. Switch:
  `[orchestrator] worktree_cleanup` (default true).
- The `saengharness-wt\` root is not swept. Plain dirs and files there (empty `2026-11-24-*` dirs,
  logs, scripts) stay for the owner.

## Sub-agents per worktree (2026-10-25)
- A sub-agent started by a bot-hosted Claude session dies with it: the hosting bot kills the CLI
  60 s after its finish event (`wrote its finish event 60s ago and has not exited — killed`),
  background or foreground agent alike. Confirmed in the bot log, 2026-10-25 01:10.
- Long parallel work: run each agent as its own `claude -p --model sonnet --effort medium
  --dangerously-skip-permissions` started by a Task Scheduler task (`schtasks /create ... /sc
  once` + `schtasks /run`); parent is `svchost.exe`, outside the bot's job. Uncommitted work in a
  killed agent's worktree survives; the next agent reviews `git status` first, commits per module.

## `.dev` in a worktree
- Smokes read `.dev/config.toml` through `CARGO_MANIFEST_DIR`, so a worktree needs `.dev`.
- Never link the main `.dev` into a worktree (junction or symlink). Copy only what the smoke
  needs, or run the smoke from the main checkout after merge.
- `.worktreeinclude` (repo root, tracked; MM.6 gate A 2026-11-28): one repo-relative path per
  line (`#` comments, blank lines, CRLF ok) of gitignored files copied into a new worktree; this
  repo lists `.dev/config.toml`, `.dev/config.local.toml`. Copier:
  `common::worktree_include::copy_includes(main, wt)`: regular files only, existing destination
  never overwritten; an entry with a symlink or junction (Windows reparse point) on any
  component of its source or destination path is skipped (WARN), so is an absolute, drive, `\`-rooted
  or `..` entry (`plain_entry`, WARN `op=worktree.include`), parents created as real dirs, no list = nothing. Callers:
  `cargo xtask worktree` (from the main checkout), the orchestrator's integration worktree
  (`bot::orchestrator::phase::integration_worktree`, from the repo), each `agent` child with a
  `cwd` worktree that passed the guard (`harness::tools::agents::copy_worktree_includes`, from the
  parent's toplevel). Log INFO `op=worktree.include copied=N`; failure ERROR, never blocks.
- Dependency links (D6, docs/designs/cpp-feedback-guards.md, 2026-12-01): an entry ending in `/`
  (e.g. `node_modules/`) is LINKED, not copied: junction on Windows (`cmd /C mklink /J <dst>
  <src>`, argument list), symlink on unix. Linked only when `<main>/<dir>` is a real directory with
  no link on its path, `git check-ignore -q <entry>` exits 0 in main and `<wt>/<dir>` does not
  exist; else WARN `op=worktree.include link_skipped reason=<source missing|source is a link|source
  not a directory|destination exists|link on destination path|not gitignored|check-ignore failed>`.
  Returned with the copied entries; INFO `op=worktree.include linked=N`. Never list `.dev/` as a
  link entry (incident below): `.dev` files stay copies.
- A repo whose child worktrees need `node_modules` (build, test, lint in the child) must list
  `node_modules/` (trailing `/`) in its own `.worktreeinclude`; without the entry a child worktree
  has no `node_modules` and its `npm`/`pnpm` commands fail. Nothing is linked automatically
  (triage item 32 #15 #16 #21 #36): auto-linking would link what a repo did not ask for.
- Unlink before every removal: `common::worktree_include::unlink_links(main, wt)` removes each
  `dir/` entry's link in `wt` (Windows `remove_dir` on the junction, else `remove_file`; never the
  target), verifies `symlink_metadata` fails, skips real dirs; any failure = `Err` + ERROR
  `op=worktree.include unlink_failed`, and the caller keeps the worktree. Callers:
  `common::worktree_gc::try_remove` (after the `in use` check, before `git status`: a link shows as
  untracked; Err = `Outcome::Kept("link not removed: ..")`; a tree kept later as dirty/unmerged
  stays unlinked), `bot::orchestrator::phase::on_owner_turn_in` (failed task store),
  `xtask/src/merge.rs` (`cleanup`, `rebase_onto_main` temp tree).
  `harness::tools::merge` cleanup does not unlink yet.
- Gotcha: a hand-run `git worktree remove` does not unlink: remove each listed `dir/` link first
  and check it is gone (bullet below), or `--force` deletes through it into main's directory.
- If a junction exists anyway: remove the link itself and verify it is gone before
  `git worktree remove`: `python -c "import os,sys; os.rmdir(sys.argv[1])" <wt>/.dev`, then
  `test ! -e <wt>/.dev` must hold. Only then `git worktree remove --force <wt>`.

## Incident 2026-10-23: main `.dev` emptied
- Symptom: after removing worktrees `m7-5-learning`, `m7-6-lead`, main `.dev\` was empty
  (test-bot `config.toml`, `config.local.toml`, `bot.db` gone).
- Root cause (confirmed): Git Bash `cmd //c rmdir "C:\1\...\.dev"` printed
  `The system cannot find the path specified.` (doubled backslashes reached cmd), so the
  junction stayed; `git worktree remove --force` then deleted through the junction into the
  main `.dev`.
- Fix: owner restores `.dev\` contents; rule above (no `.dev` junctions; verified unlink first).
- Lesson: never chain a destructive step after an unchecked cleanup step; check `test ! -e`.

## Removing a worktree (2026-10-28)
- `git worktree remove` refuses while coverage leftovers sit in the tree: `cargo llvm-cov` (run by
  [check-tests-pass](dev-scripts.md#check-tests-pass)) writes `default_*.profraw`, one per test
  binary, into the worktree root. Clean them first (build junk, never commit; `*.profraw` gitignored since 2026-10-30 - the doc claimed it before the rule existed, corrected):
  `rm -f <wt>/default_*.profraw`, then `git worktree remove --force <wt>` and
  `git branch -D <branch>`.
- `cargo fmt --all` in a worktree rewrites files the task never touched (seen 2026-10-28:
  `crates/bot/src/harness_builtins.rs`, `xtask/src/check_author.rs`; cause suspected: the same
  reflow the fmt gotcha in [dev-scripts](dev-scripts.md#gotchas) describes). Restore them
  (`git checkout -- <paths>`) instead of committing them, and format only your own files
  (`rustfmt --edition 2024 <paths>`).
