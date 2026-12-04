# sync-docs guard

Owner 2026-12-03 (design: [designs/sync-docs.md](designs/sync-docs.md), revision 3).

## What it does
- The first git `commit` / `merge` / `push` an LLM runs in an **armed** thread (claude Bash hook or
  Anvil `run_terminal_command`, orchestrator or child) is refused once with
  `Before this <verb>, sync the docs:\n<sync_docs::PROMPT>\nThen re-run the same command.`
  The refusal disarms the thread, so the retried command runs.
- Armed = a code file changed since the sync point AND (no sync yet in this thread, OR at least
  `min_turns` turns started since the sync). A docs-only change never fires.
- `!sync-docs`, `!sync-doc`, `!syncdocs`, `!syncdoc` (`dispatch::COMMANDS`, `Rule::Word`, any
  case): moves the sync point to now, then starts `Job::synthetic(channel, PROMPT, TurnKind::Bot)`.
- Not a security boundary: a commit through a script passes. `merge_branch` / `merge_main` (no
  shell) are not guarded.

## Code
- `crates/common/src/rule_hook/sync_docs.rs`: `PROMPT`, `STATE_NAME` (`sync_docs.json`), `State`,
  `load/save`, `landing(segment)` (verb of `git [global opts] commit|merge|push`; `--abort`,
  `--quit`, `--dry-run`, `merge-base`, `commit-tree` do not count), `code_changed_since`,
  `armed`, `check` (the guard), `begin_turn` (bot, per turn), `mark_synced` (`!sync-docs`),
  `min_turns(&Settings)` / `default_min_turns()`.
- `rule_hook::deny_reason` calls `sync_docs::check` first, before R4-R6; `full_shell` does NOT lift
  it. `Context` gains `sync_docs: Option<String>` (state path; `None` = off, older context files)
  and `sync_docs_min_turns`. Written by `rule_hook::write_context_full(.., sync_docs: Option<u64>)`.
- Bot `jobs::run_job` (where the rule-hook context is written): `RunBackend::sync_docs_min_turns()`
  `Some` => `sync_docs::begin_turn(<session>/sync_docs.json, repo)` then `write_context_full`.
- `!sync-docs` handler: `dispatch/commands.rs` `sync_docs` (`mark_synced` with
  `JobControl::repo(cid)`, then the job).

## State `<data>/sessions/<cid>/sync_docs.json`
- `{synced, sync_head, sync_turn, turn, sync_dirty}`. Missing file: `begin_turn` creates it with
  `sync_head` = repo HEAD (`""` = no repo / unborn), then `turn += 1` every turn.
- Code change: `git diff --name-only -z <sync_head>` (work tree vs that commit: committed, staged,
  unstaged) + `git ls-files --others --exclude-standard`; `sync_head` `""` = every tracked file.
  Code = `policy::Class::of` in Source/Test/Script/Build (`.md` is Docs, `.toml` Config).
- `sync_dirty` (path -> `git hash-object` blob, `""` = deleted): code files already dirty at the
  sync point. Unchanged since, they do not re-arm, so the retried commit that lands them after
  `sync_head` does not count as a new change. Needed because `sync_head` = HEAD at the refusal,
  before the commit runs. Deviation from the design (revision 3 listed only
  `{synced, sync_head, sync_turn, turn}`): without it the retried commit's own files would re-arm
  the guard after `min_turns` turns with no new code change.
- Children share the parent's state (same `SAENGHARNESS_RULE_HOOK` context); `repo` = the child's
  worktree, and `git diff <sync_head>` works there (worktrees share objects).

## Fail open
- Context `sync_docs` `None`, empty/missing repo, state unreadable or corrupt, state unsaved:
  the command runs. WARN `op=sync_docs.state path=.. error=.. next=allow`.
- `sync_head` unknown to git (rewritten history) or git failure: not armed, WARN
  `op=sync_docs.git .. next=allow`.
- Fired: INFO `op=sync_docs.guard outcome=fired verb=.. repo=.. turn=.. cmd=<redacted, 200 chars>`;
  not armed: DEBUG `outcome=not_armed`. Manual: INFO `op=sync_docs.manual`.

## Config (`[saengharness]`)
- `sync_docs_guard = "on"` (`keys::SAENGHARNESS_SYNC_DOCS_GUARD`; a falsy value = off),
  `sync_docs_min_turns = 3` (`keys::SAENGHARNESS_SYNC_DOCS_MIN_TURNS`, 0..=10000).
- Read per turn by `Backends::sync_docs_min_turns` (`sync_docs::min_turns(&self.d.settings)`),
  reached through `RunBackend::sync_docs_min_turns`; the trait default (test fakes) is
  `sync_docs::default_min_turns()` (the `keys::` defaults). Test
  `commands::sync_docs_settings_reach_the_backend`.

## Tests
- `cargo test -p common --test all sync_docs` (`crates/common/tests/rule_hook.rs`): fires once,
  retry runs, docs-only does not fire, merge/push fire, `--abort`/`log`/`--dry-run` do not,
  re-arm needs a code change and 3 turns, corrupt state / unknown head fail open, unborn repo,
  `full_shell` (child process: the flag is process-wide).
- `cargo test -p bot --test all sync_docs` (`crates/bot/tests/commands.rs`): each alias starts the
  job with `PROMPT` and writes the synced state.
