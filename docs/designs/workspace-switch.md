# Workspace switch and repo-thread defaults (design, proposed 2026-12-08)

Owner gate answer A (2026-12-08). Extends [thread-settings](thread-settings.md) P8/P10.

## Problem (confirmed 2026-12-08, log + code)
- A thread opened from the explorer (`explorer.rs` ~805) queues its first job as `TurnKind::Bot`;
  `Jobs::settings_hold` (`jobs.rs:1629`) only acts on owner turns (`thread_settings::parks`), so no
  card and no `thread_settings` row. No row reads `Worktree` (`thread_settings::workspace` ~697),
  so the thread runs worktree although P8 found no other thread (`threads=[]`) and config says
  `in_place`. `!work` threads (`work.rs` ~2237, `bind_thread`) have the same gap.
- Switching in-place -> worktree while the checkout is on a work branch: `integration_worktree`
  (`phase.rs:299`) returns `None` off `main`/`master`, so the turn runs in the repo itself and
  `merge_branch` stays refused: neither mode.
- Switching with uncommitted tracked changes: the next worktree task starts from `HEAD` without them.
- After a switch the resumed LLM still holds the old tree's path.

## Goals
- G1 Every repo thread gets a row with the P8 default at bind time: explorer and `!work` threads
  included. The explorer thread also gets the settings card (no Start wait: the bot turn runs at once).
- G2 Workspace switch (card select, phase `idle` only, as today) is safe:
  - refused when the checkout has uncommitted tracked changes (`git status --porcelain
    --untracked-files=no` non-empty);
  - in_place -> worktree: store the checkout's current branch in the row (`return_branch`), then
    `git switch main|master` in the checkout (whichever exists); the integration worktree is still
    made when the next task starts (`on_owner_turn_at`, unchanged);
  - worktree -> in_place: remove the thread's live integration worktree if any (reuse
    `remove_empty_integration` / `drop_unused_integration` path; a worktree with commits not in main
    is kept and the switch refused with a card line), then `git switch <return_branch>` when set and
    the branch exists; clear `return_branch`;
  - another in-place thread of the same repo listed (P8 `earlier.in_place()` non-empty): never
    switch the checkout's branch; allow the switch only when the checkout is already on
    `main`/`master`, else refuse with a card line naming the thread(s).
- G3 One-shot prompt line on the first turn after a switch (English, `[Harness context]` block
  `workspace_switch`):
  - to worktree: `[Workspace switched: in-place -> worktree. This task runs in the integration worktree <dir> on branch <b>; the checkout <repo> is no longer your working tree: do not edit it.]`
    (`<dir>`/`<b>` read from the task state after `on_owner_turn_at`; no task yet = omit those parts);
  - to in_place: `[Workspace switched: worktree -> in-place. You now edit <repo> on branch <b> directly; earlier worktree paths are gone.]`
  - stored as a pending flag on the row (`switch_note TEXT NULL`), cleared once injected.
- G4 Other in-place threads: unchanged (existing `shared with thread(s)` line; the LLM resolves).

## Non-Goals
- No worktree creation at switch time (owner gate A).
- `!work` threads get the row but no card (automatic pipeline).
- No switch to Worktree while a task is open (existing `Note::Busy`). Superseded for In-place (owner 2026-12-09): a switch to In-place always lands; leftovers go to the LLM ([thread-settings](thread-settings.md) D5).
- No change to how worktree tasks create/remove integration worktrees.

## Design
- D1 Row at bind time: new `thread_settings::ensure_row(conn, channel, workspace)` — INSERT
  `started = 1`, `mode = 'orchestrator'`, `workspace` = `default_workspace(config, earlier)`; ON
  CONFLICT DO NOTHING. Called from `Jobs::run_job` where `job.repo` is bound (`jobs.rs` ~1940) for a
  job that `settings_hold` did not park (bot kind or settings off), Anvil backend only, so explorer
  and `!work` (if it goes through `run_job` with a repo; else at `work.rs` bind) both get it.
  Explorer thread: after the row, post the settings card (`settings_card`, no hold, Start
  disabled/hidden since `started = 1`). INFO `op=thread_settings.ensure_row channel workspace
  earlier=[..] source=explorer|work`.
- D2 Schema: migration step adds `return_branch TEXT` and `switch_note TEXT` (NULL default).
  `Stored` gains both fields.
- D3 Switch executor `thread_settings::switch_checkout(repo, from, to, row, earlier) ->
  Result<SwitchOutcome, Refusal>` (pure git calls via `sloppy_guard::run_git`/`phase::git_in`,
  blocking, run in `spawn_blocking` from `Jobs::thread_settings` before `save_workspace`).
  Refusal kinds (each a new `Note` with `t!(th, en)` card text, INFO `outcome=refused reason=`):
  `Dirty`, `SharedOffMain { threads }`, `NoMain`, `WorktreeHasWork { dir }`, `GitFailed { error }`.
  Success stores workspace + `return_branch` + `switch_note` in one write; the card re-reads the
  resolver after the write (AGENTS.md UI rule).
- D4 Prompt line: `jobs.rs` ~2300 (where the `workspace` block is added) reads and clears
  `switch_note`, formats G3 with the task's `work_dir`/`work_branch` (after the phase hook) or
  the repo + branch; `injected.add("workspace_switch", ..)`. Text English only.
- D5 Logging: every git step INFO `op=thread_settings.switch step=status|switch|remove repo
  branch outcome`; failures ERROR with the git error and `next`.

## Implementation plan
1. W1 (D1, D2): `crates/bot/src/thread_settings.rs` (`ensure_row`, migration, `Stored`),
   `crates/bot/src/jobs.rs` (`run_job` call + explorer card), `crates/bot/src/lib.rs` or wherever
   `MIGRATIONS` lives; tests in `crates/bot/tests/thread_settings.rs` (row created with in_place when
   no earlier thread, worktree when one exists, existing row untouched, bot turn not parked).
2. W2 (D3, D5): switch executor in `thread_settings.rs`, wiring in `jobs.rs::thread_settings`;
   tests in `crates/bot/tests/thread_settings.rs` with a temp git repo: dirty refused; in_place ->
   worktree stores branch and lands on main; back restores branch; shared + off main refused;
   integration worktree with unmerged commits refused; empty one removed.
3. W3 (D4): prompt line in `jobs.rs`; test that the first turn after a switch carries the line
   once and the second does not.
4. Docs: `docs/designs/thread-settings.md` (P8/P10 pointer to this doc), `docs/orchestrator.md`
   workspace section, `docs/prompt-injections.md` (new `workspace_switch` block), TODO.md items.

## Verification
- `cargo test -p bot --test all thread_settings`
- `cargo test -p bot --test all orchestrator_phase`
- `cargo test -p bot --test all explorer`
- `cargo xtask gate --only check-lang` (t! texts), `cargo xtask gate --only check-config` if a key is added (none planned).
- Manual (optional): open a thread from the explorer in an empty repo channel: card shows In-place
  and `!settings` agrees; switch to Worktree on a work branch: checkout lands on main; switch back:
  branch restored.

## Risks
- Switching the checkout's branch under the owner's own editor (IDE open on the repo): the dirty
  check covers unsaved-to-disk only; files open in an editor may reload.
- `return_branch` deleted meanwhile: switch back stays on main, card line says so.

## As built (2026-12-08)
- `!work` threads: `work.rs` `thread_of` calls `WorkHost::ensure_settings_row` once for a new thread; `LiveHost` forwards to `JobControl::ensure_thread_row`, `Jobs::ensure_row_for` (shared with `ensure_settings_row`) creates the P8-default row, no card. Test `thread_settings_work_thread_gets_the_bind_time_row` (`tests/jobs.rs`).
- `ensure_settings_row` runs in `run_job` for any non-parked repo-binding job (owner turn with settings off included), not only bot kind; the card is posted only for `TurnKind::Bot` + `new_thread`.
- Switch note flag stores the target workspace (`in_place`/`worktree`) in `switch_note`; the line text is built at injection time.
- `switch_checkout` takes the session dir (for `phase::release_integration`, new, built on `remove_empty_integration`); a non-git repo path switches nothing.
- Shared in-place thread + checkout on main: switch to worktree changes no branch (no `return_branch`).
- Not run: no Discord smoke; fixture `components/thread_settings.json` unchanged (card layout not changed).
