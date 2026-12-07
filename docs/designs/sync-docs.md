# sync-docs guard

Superseded 2026-12-07: automatic guard removed, replaced by post-turn button ([sync-docs](../sync-docs.md)).

Owner 2026-12-03 (revision 3: no button; a guard on commit/merge/push; the first sync also needs
a code change). Status: built 2026-12-03 ([sync-docs](../sync-docs.md)).

## Goals
- Any LLM in a thread (claude CLI turn or Anvil turn, orchestrator or child) that runs a git
  `commit`, `merge` or `push` while the thread is **armed** gets that command refused once; the
  refusal text carries `sync_docs::PROMPT` (the owner's text) plus "then re-run the command".
  The refusal disarms the thread, so the retried command runs.
- Re-arm when BOTH hold (owner): at least 1 code file changed since the sync point AND at least
  `SAENGHARNESS_SYNC_DOCS_MIN_TURNS` (default 3) turns started since it. This stops the guard from
  firing on back-to-back commit/merge/push runs.
- First sync of a thread (owner, revision 3): armed only when at least 1 code file changed since
  the thread's first turn in that repo; the turn count does not apply (nothing to repeat yet). A
  docs-only commit never fires.
- `!sync-docs`, `!sync-doc`, `!syncdocs`, `!syncdoc` (typo aliases): start a turn with the prompt
  by hand; it also disarms (sync point = now).

## Non-Goals
- No button, no card, no stored reply.
- The orchestrator tools `merge_branch` / `merge_main` (no shell) are not guarded: the children's
  commits and the orchestrator's own shell commits already hit the guard. Add on request.
- Not a security boundary: best effort like the rest of `rule_hook` (a commit through a script
  passes).

## Design
- State file `sync_docs.json` in the thread session dir (next to `rule_hook.json`):
  `{ "synced": bool, "sync_head": "<sha or empty>", "sync_turn": u64, "turn": u64 }`
  (as built, plus `sync_dirty`: path -> blob hash of the code files dirty at the sync point;
  unchanged since, they do not re-arm. Reason: `sync_head` = HEAD at the refusal, before the
  retried commit lands those files, so without it that commit alone re-arms after `min_turns`). Missing
  file: the bot creates it on the turn start with `synced=false`, `sync_head` = the repo HEAD then
  (empty when no repo or no commit yet).
- Bot, per turn (`jobs.rs`, where `rule_hook::write_context_with` runs): `turn += 1`, and the
  context file gains `sync_docs: Option<String>` = the state file path (None when
  `SAENGHARNESS_SYNC_DOCS_GUARD` is off) and `sync_docs_min_turns`.
- Guard in `common::rule_hook::deny_reason` (one place; both the claude PreToolUse hook and the
  Anvil `run_terminal_command` call it), checked before the R4-R6 hits and NOT lifted by
  `full_shell`:
  1. A segment matches `git ... (commit|merge|push)` (reuse `segments`; `merge --abort`,
     `commit --dry-run` do not count).
  2. `armed(state, repo)` = `code_changed_since(repo, sync_head)` and (`!synced` or
     `turn - sync_turn >= min_turns`). `code_changed_since`: `git diff --name-only <sync_head>`
     (empty `sync_head`: every tracked file counts as changed) plus untracked
     (`git ls-files --others --exclude-standard`), any path with `policy::Class` in
     Source/Test/Script/Build. Git failure = not armed (fail open, WARN).
  3. Armed: write `synced=true, sync_head=HEAD, sync_turn=turn`, INFO `op=sync_docs.guard
     outcome=fired repo=... cmd=<redacted 200 chars>`, return
     `"Before this <commit|merge|push>, sync the docs:\n<PROMPT>\nThen re-run the same command."`
  Not armed: INFO only at debug detail, run on.
- State I/O error = fail open with WARN `op=sync_docs.state path error next=allow`.
- `!sync-docs` handler: `Job::synthetic(channel, PROMPT, TurnKind::Bot)` and writes the synced
  state (HEAD of the thread repo, current turn).
- Config (`config.example.toml` + `keys::`): `SAENGHARNESS_SYNC_DOCS_GUARD = "on"`,
  `SAENGHARNESS_SYNC_DOCS_MIN_TURNS = 3`.
- Child agents: their terminal reads the same `SAENGHARNESS_RULE_HOOK` env as the parent, so they
  share the thread's state (one prompt per thread, not per child). The child's `repo` = its
  worktree; `git diff <sync_head>` works there since worktrees share objects.

## Implementation plan (one coder item, W1)
1. `crates/common/src/rule_hook/sync_docs.rs`: `PROMPT`, `State`, `load/save`, `is_vcs_landing(segment)`,
   `armed(...)`, `code_changed_since(...)`; `Context` fields; hook into `deny_reason`.
   Tests `crates/common/tests/rule_hook.rs` (filter `sync_docs`): first commit with a `.rs` change
   fires; first commit with only `.md` changes does not; retry
   passes; merge/push fire; `merge --abort`/`git log` do not; not re-armed under 3 turns;
   not re-armed with only `.md` changes; re-armed with a `.rs` change after 3 turns; corrupt state
   = fail open; `full_shell` does not lift it.
2. `crates/bot/src/jobs.rs`: turn counter + context fields; config keys.
3. Aliases in `dispatch::COMMANDS`, handler in `dispatch/commands.rs`; test in
   `crates/bot/tests/commands.rs` (filter `sync_docs`): each alias starts a job with `PROMPT` and
   writes synced state.
4. Docs: new `docs/sync-docs.md`, `docs/harness.md#rule-hook` line, `docs/dispatch.md`,
   `docs/config.md`, README Turns row,
   `assets/help.md` / `assets/help.en.md`, `config.example.toml`.

## Verification
- `cargo test -p common --test all sync_docs`
- `cargo test -p bot --test all sync_docs`
- `cargo xtask gate --only check-config`
