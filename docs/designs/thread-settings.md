# Thread settings card (orchestrator mode, workspace)

Status: phase 1 implemented (2026-12-07: mode card, hold, `!settings`; no Workspace select); phase 2 (in-place) not designed. Draft rev 2 (rev 2: impact of non-default choices on the item-3 options), owner request 2026-12-07. Pattern: [owner-emails](owner-emails.md) card.

## Goals
- G1 A new Anvil thread posts a settings card right after the repo binds (same point as the
  owner-emails card, `jobs.rs` after `save_pending_repo`). Fields:
  - Mode: `Orchestrator` (default) | `Direct`.
  - Workspace: `Worktree` (default) | `In-place`.
  - Button `Start` (th `เริ่ม`).
- G2 The first turn waits for `Start` (owner 2026-12-07): the orchestrator turn creates the
  integration worktree and branch before the model runs (`phase::on_owner_turn_in`), so the
  choice must be known first.
- G3 Choice stored per thread; every renderer reads one resolver (AGENTS.md "UI state comes from
  one source").
- G4 In-place workspace: no integration worktree, no child worktree; every edit lands in the
  thread's checkout on whatever branch is checked out (the branch the owner sees). Sub-agents
  redesigned so edits never collide: serial editing children, enforced by a harness guard, plus
  matching rule text.
- G5 `!settings` re-opens the card in a thread.

## Non-Goals
- No card for claude / agy / grok / codex threads (no orchestrator, no harness worktree guard).
- No change to the worktree flow (default); it stays exactly as today.
- Item 3 extra options: undecided (owner 2026-12-07), listed under Candidates only.
- No automatic commit on main in in-place mode: the repo's own hooks decide (see D6).

## Design
- D1 Store: bot migration step (append to `bot::MIGRATIONS`, `crates/bot/src/lib.rs`)
  `thread_settings (channel INTEGER PRIMARY KEY, mode TEXT NOT NULL, workspace TEXT NOT NULL,
  started INTEGER NOT NULL DEFAULT 0, updated_at REAL)`. Module `crates/bot/src/thread_settings.rs`:
  `load(db, channel) -> Option<Stored>`, `save(db, channel, mode, workspace)`, `start(db, channel)`.
  Values `orchestrator|direct`, `worktree|in_place`; unknown text reads the default (WARN once).
- D2 Resolver `thread_settings::resolve(settings, stored, backend, card, profile_ok) -> Resolved
  {mode: Mode, workspace: Workspace}`. Mode: stored `direct` = Direct; stored `orchestrator` or
  none = today's `orchestrator::mode(enabled, backend, card, profile_ok)` (config kill-switch,
  card thread and `orchestrator = false` profile still force Direct). Workspace: stored or
  `[thread_settings] workspace` default. `Backends::agent_mode` calls it, so `harness::argv
  --agent`, the job card `🎼` line and the multi-item block follow it. Ends design D2 of
  [orchestrator Mode](../orchestrator.md#mode) ("no per-thread toggle").
- D3 Card: `crates/bot/src/thread_settings.rs::card(stored, resolved)`: two selects (type 3,
  one value each, `default` = resolved value) + `Start` button. custom ids
  `saengharness:tset:<mode|ws|start>:<channel>`, routed in `router.rs` on `KIND = "tset"`,
  owner-only. Text `t!(th, en)`. A select click saves and edits the card reading the resolver
  after the write. `Start` sets `started = 1`, disables the controls, releases the held turn.
  Fixture `crates/bot/tests/fixtures/components/thread_settings.json` pinned in
  `crates/bot/tests/components.rs`.
- D4 Hold of the first turn: in `run_job`, Anvil backend, a bound repo and no row with
  `started = 1`: post the card (once; a second message while waiting does not post another),
  park the job (reuse the held-message queue: the job is re-queued on `Start`), INFO
  `op=thread_settings.hold channel job`. `Start` re-queues it, INFO `op=thread_settings.start
  mode workspace`. Restart: a parked job comes back with the card (row not started). Config
  `[thread_settings] enabled = true` (off = no card, no hold, config defaults as today),
  `workspace = "worktree"`. No timeout (owner: the turn waits).
- D5 `!settings` (thread with a repo, Anvil): posts the card again. Mode change: next turn.
  Workspace change while the task phase is not `idle`: refused with a card line ("finish or
  close the task first"), since the open task already has (or lacks) an integration worktree.
- D6 In-place workspace, bot side:
  - `phase::on_owner_turn_in` skips `integration_worktree` (`work_dir` stays empty, the turn
    runs in the repo = the checked-out branch). `drop_unused_integration` no-op.
  - Env to the harness turn (`bot::harness::orchestrator_env`): `SAENGHARNESS_WORKSPACE`
    `in_place` | `worktree`, also for Direct turns (base3 spawns children too).
  - Task records `base_sha` (HEAD) and `base_tree` (`common::process::snapshot_tree`) at
    intake, so the handover diff is the task's own changes even on a dirty tree.
  - Prompt line (English, per turn): `[Workspace: in-place on branch <b>. Sub-agents run in
    this tree one editor at a time; no worktree, no merge_branch.]`.
- D7 In-place workspace, harness guards (`crates/harness/src/tools/worktree.rs`, `agents.rs`,
  `tools/merge.rs`; reader `shell_guard::workspace()` with a thread-local test seam like
  `main_only_for_test`):
  - `check_child_cwd` in in-place: an editing child gets the parent's tree (`cwd` omitted or
    equal to it); `cwd: "new"` or another worktree is refused `[guard: workspace]` ("this thread
    works in place; omit cwd").
  - Editor lock: at most ONE editing child (any role) alive per session. A second editing
    `agent` while one runs (background or not) is refused with the running child's name and
    "wait with task_output, then start the next". Read-only children (`read_only: true`) are
    not limited. Lock = the session's agent table (live editing rows), no new file.
  - Write scope: the existing item-scope overlap check stays; the lock already serializes
    editing children, and the orchestrator itself writes only non-code classes.
  - Child commits: none (like [main-only](../orchestrator.md#main-only-repos)); the child leaves
    changes uncommitted. Its report diff = tree against the tree snapshot taken at its spawn
    (`base_tree`, reuse `notebook::set_base_tree`).
  - `merge_branch`: in-place returns `nothing to merge: in-place workspace` and marks the
    agent's items merged (they are already in the tree). `merge_main`: refused in-place
    ("in-place: no integration branch; commit per the repo's rules"). Drift review diffs
    `base_tree..working tree`.
  - Handover: commit is the orchestrator's (full_shell) per the repo's Commits rule on the
    checked-out branch; a hook rejection (e.g. this repo's `check-branch` on `main`) = leave
    uncommitted and say so. Never bypass the hook.
- D8 Rules (in-place only, injected when `SAENGHARNESS_WORKSPACE=in_place`):
  - `assets/skills/role-orchestrator/SKILL.md` new section `## In-place workspace`: no
    `cwd`, one editing child at a time (wait for it before the next), reviewers/scouts
    read-only and may run while no editor runs, no `merge_branch`/`merge_main`, commit at
    handover per repo rules.
  - `assets/roles/coder.md`, `writer.md`: "in an in-place thread you share the tree: touch only
    `files.write`, never stash/reset/checkout/clean, never commit".
  - `assets/prompts/backend_rules.md` Safety "sub-agents and branches": exception sentence
    "unless the turn says `Workspace: in-place`: then children share the tree one editor at a
    time"; same in `sub_agent_rules.md`.
  - Rule-guard pairing ([orchestrator](../orchestrator.md)): each new rule line names its guard
    (`[guard: workspace]`).
- D9 Logging: INFO `op=thread_settings.save channel mode workspace`, `op=agent.editor_lock
  refused running=<name>`, `op=orchestrator.workspace in_place base_sha`. ERROR on DB failure
  with channel and cause; the card then says it was not saved and the turn starts with
  defaults.

## Risks
- In-place on a tree the owner edits at the same time: the task diff picks up the owner's edits
  (base_tree only excludes edits made before intake). Card text warns.
- Serial children make big tasks slower; reviewers can still run read-only.
- A crashed editing child leaves partial edits in the tree; the orchestrator sees them in the
  next diff (no worktree to discard).

## Impact of non-default choices on the item-3 options (rev 2)
Facts from code: `base3` (Direct) has no `merge_branch`, `merge_main`, `notebook`,
`set_sub_agent_models` (`harness::roles::ORCHESTRATOR_TOOLS` is the orchestrator row only);
unattended approvals need `Mode::Orchestrator` (`bot::harness`, `bypass` line ~379);
`worktree_cleanup` acts on merged worktrees (`bot::harness` ~267, `worktree_gc::try_remove`).

| option | Orchestrator + Worktree (default, today) | Direct (either workspace) | Orchestrator + In-place |
|---|---|---|---|
| `merge_main` | as today | not used: base3 has no tool, no integration branch; the model commits/pushes per repo rules itself | not used: refused (D7), no integration branch; commit at handover on the checked-out branch |
| unattended approvals (`bypass_approval_wait`) | as today | off: Direct owner turns stay attended (cards wait), as today for a Direct turn | as today (mode is Orchestrator) |
| sub-agent model card (`set_sub_agent_models`) | as today | not used: base3 has no tool, children run the baseline | as today; the editor lock makes children serial, so one card per role still fits |
| `worktree_cleanup` | as today | Worktree: no integration worktree (Direct never had one); base3 children still get `cwd: "new"` worktrees, which the harness does not clean (today's behaviour). In-place: nothing to clean | nothing to clean (no worktree) |
| profile / model / effort | as today (dashboard, per thread) | unchanged; a profile with `orchestrator = false` already forces Direct, so the card shows Mode = Direct greyed with that reason | unchanged |

Consequences for the card:
- Item-3 selects that are not used by the chosen mode/workspace render disabled with a one-line
  reason (`t!`), never hidden, so the owner sees why (UI rule: renderers read the resolver).
- Direct + Worktree = today's Direct turn exactly (e.g. an `orchestrator = false` profile).
  Direct + In-place: base3 children share the tree under the same editor lock (D7 applies to
  base3 too, it reads the same env).
- No item-3 option changes its meaning in the default column: picking only defaults = today.

## Impact sweep (scout S1, 2026-12-07; gaps not covered by D1-D9)
Owner order at approval: check impact thoroughly; a needed change beyond the design is written
here first and designed later. Line numbers at base 027d6c5.

Phase 1 (mode toggle + card + hold) gaps, small, fold into W1:
- G-P1 Parked first job has no pending marker: the marker is written at `jobs.rs:1748`, the hold
  sits at `:1519`; `recover_pending` (`jobs.rs:4164`) reads only markers, so a restart loses the
  parked job. Fix: persist the parked prompt (marker before park, or a column in
  `thread_settings`) and re-queue it at boot.
- G-P2 Follow-ups while parked: `dispatch.rs:899-940` `hold()` sees a running job and makes held
  cards; `Send now` (`router/held.rs:95-117`) would run `run_job` again. Fix: while parked, a
  follow-up gets a "press Start first" line; held cards stay queued.
- G-P3 No kill button while parked (posted at `jobs.rs:1697-1710`, after the hold). Fix: `!stop`
  drops the parked job and marks the card.
- G-P4 Hold scope: only `TurnKind::Owner` with a bound repo and not `is_card`; goal loop
  (`jobs.rs:597`), scheduler (`scheduler.rs:24,156`), retry (`jobs.rs:3307-3393`), `FeedbackAsk`,
  `Browser` run with the stored or default settings, never parked.
- G-P5 Dashboard `🎼 Mode` line (`dashboard.rs:827-835`, `orchestrator::dashboard_line`) is a
  second resolver: it shows the default a NEW thread gets; label it so.
- G-P6 `JobControl::agent_mode` wrappers `jobs.rs:272,464` and the stub `bot/tests/jobs.rs:439`
  change with the resolver signature.
- G-P7 `ping` turns (`harness_turn.rs:676-681`) stay Direct and read no setting.

Phase 2 (in-place workspace) gaps, large, NOT designed yet:
- G-I1 (high) Orchestrator turn-end guard `shell_guard.rs:347-393` snapshots its own tree; in
  place, a child's source edits land in that tree and would be undone or struck as the
  orchestrator's code writes. Same blame issue documented at `merge.rs:197-200`.
- G-I2 Every main-only seam is the natural in-place seam but is gated on `main_only()` only:
  `tools/agents.rs:1031,1081,1693`, `brief.rs:847`, `shell_guard.rs:531` (child commit/stash
  refusal), `notebook.rs:319` (`merge_base`), `efficiency.rs:473`.
- G-I3 `review_brief` (`notebook.rs:312-325`) needs `Meta.cwd`; in place there is none, so the
  reviewer gets no cwd line and no diff base; `drift_brief` (`notebook.rs:243`) and
  `drift_verdict` (`merge.rs:1142`) diff against a branch base.
- G-I4 Editor lock source: `background::running_agents` (`tools/background.rs:432-444`) is
  process-local; foreground children may not register. Needs its own registry.
- G-I5 `[guard: workspace]` needs a `GUARD_*` const and `GUARDS` entry (`common/src/policy.rs:25,50`)
  and rule-guard pairing tests (`harness/src/roles.rs:814-832`). Role cards `assets/roles/
  {coder,writer,orchestrator}.md:10` state `[guard: worktree]` unconditionally; static rule
  files (`backend_rules.md:30-36,77`, `sub_agent_rules.md:36-38`, role-orchestrator SKILL
  `:13,36,43-48,55`, self-repair SKILL `:40-41`, `multi_item.rs:20-74,486`) need a per-turn
  variant, since the files are static and pairing tests want unconditional rules.
- G-I6 Children on a protected branch: `worktree.rs:25,199-205` refuses `main` only for an explicit
  cwd; in place on `main` the bare path skips it. Decide: allowed (owner: "the checked-out
  branch") but this repo's `check-branch` hook then refuses the commit.
- G-I7 Two in-place threads on one checkout: nothing serializes them (`gate::repo_key`,
  `jobs.rs:1370`, covers gates only). Options: refuse a second in-place thread per repo, or
  a per-checkout editor lock.
- G-I8 `ensure_integration` (`phase.rs:168`) must skip in place too; the handover notice
  (`phase.rs:~710`) needs an in-place text naming the checked-out branch and "uncommitted".
- G-I9 `agent` tool and `merge_branch`/`merge_main` descriptions (`agents.rs:1590`,
  `merge.rs:1974`) and `bare_refusal` (`worktree.rs:122-130`) hard-code worktree wording;
  hiding `merge_*` in place (`roles.rs:605,656`) is an alternative to refusing them.
- Unverified: whether the orchestrator's own commit on `main` passes `rule_hook` R7.

## Candidates for item 3 (undecided, owner 2026-12-07)
Each would be one more select on the same card, stored in `thread_settings`, read by its
existing key's reader with the thread value first.
- `merge_main`: ask | auto | never per thread (today `[orchestrator] merge_main`).
- Unattended approvals: `bypass_approval_wait` per thread.
- Sub-agent model card: skip the owner approval card, run the proposal at once.
- `worktree_cleanup` per thread.
- Anvil profile / model / effort: already on the dashboard; the card could show them for the
  first turn too.

## Phase 1 as built (drift review 2026-12-07, differences from D1-D4)
- No `workspace` column yet (phase 2 adds it); the parked prompt is stored in the
  `thread_settings` row (G-P1), so Start after a restart runs it once; the card is not
  re-posted at boot.
- Only the binding (first) owner turn parks; a follow-up while parked ends at once with one
  line in `run_job`, no model turn (G-P2).
- G-P3 uses the existing `!kill`, not a new `!stop`.

## Implementation plan
Phasing (2026-12-07, after the impact sweep, per the owner's approval note): phase 1 = mode
toggle, card, hold (D1-D5 minus workspace, D9, gaps G-P1..G-P7). The Workspace select and
D6-D8 (in-place) wait for a phase-2 design that closes G-I1..G-I9; until then the card has no
Workspace select and every thread works as `worktree`.

1. W1 bot (store, resolver, card, hold, `!settings`, env, phase skip): D1-D6, D9.
   Files: `crates/bot/src/{lib.rs,thread_settings.rs,jobs.rs,router.rs,backends.rs,harness.rs,
   orchestrator.rs,orchestrator/phase.rs,dispatch/commands.rs}`, `config.example.toml`.
   Tests: `crates/bot/tests/thread_settings.rs` (resolver table incl. stored direct over config
   on; kill-switch off forces Direct; workspace default), component fixture pin, router click
   saves and card reads resolver, hold-then-start re-queues once, in-place skips the integration
   worktree (`orchestrator_phase`), job card and argv agree with stored direct (one test, two
   renderers).
2. W2 harness guards: D7. Files: `crates/harness/src/tools/{worktree.rs,agents.rs,merge.rs}`,
   `crates/harness/src/shell_guard.rs`. Tests: `harness/tests` in-place child without cwd
   allowed, `cwd: "new"` refused, second editor refused while first runs, read-only allowed,
   merge_branch no-op, merge_main refused; worktree mode unchanged. Parallel with W1 (disjoint
   files; contract = env `SAENGHARNESS_WORKSPACE`).
3. W3 rules and docs: D8, `docs/orchestrator.md` (Mode, new `## Workspace`), `docs/dispatch.md`
   (`!settings`), README row, `config.example.toml` comment. After W1+W2.

## Verification
- `cargo test -p bot --test all thread_settings`
- `cargo test -p bot --test all components`
- `cargo test -p bot --test all orchestrator_phase`
- `cargo test -p harness --test all worktree`
- Manual (owner, after install): new Anvil thread, pick Direct + In-place, Start; ask for a
  two-file change; confirm no `-wt` dir, edits on the checked-out branch.
