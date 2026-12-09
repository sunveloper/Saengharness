# Thread settings card (orchestrator mode, workspace)

Status: phase 1 implemented (2026-12-07: mode card, hold, `!settings`); phase 2 (in-place, rev 5) implemented 2026-12-07 (W4 harness/common, W5 bot, W7 thread_presence, W8 check-branch, W6 rules/docs); as-built differences in `## Phase 2 as built`; reference: [orchestrator Workspace](../orchestrator.md#workspace). Design history: rev 5 = repo rule follows in-place commit/push, one thread-presence function P11; rev 4 = owner revise of P7 push card, P8 earlier threads from Discord, in-place default. Draft rev 2 (rev 2: impact of non-default choices on the item-3 options), owner request 2026-12-07. Pattern: [owner-emails](owner-emails.md) card.

## Goals
- G1 A new Anvil thread posts a settings card right after the repo binds (same point as the
  owner-emails card, `jobs.rs` after `save_pending_repo`). Fields:
  - Mode: `Orchestrator` (default) | `Direct`.
  - Workspace: `In-place` (default) | `Worktree` (default when an earlier thread of the repo
    is still in Discord; rev 4, see P8).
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
- D5 `!settings` (thread with a repo, Anvil): posts the card again. Mode change: next turn, any
  time, mid-task included (owner 2026-12-09); a pick that changes the resolved mode of a started
  thread stores `mode_note`, the next turn's one-shot `mode_switch` line
  (`[Mode switched: orchestrator -> direct. An orchestrator task is open (...)...]`) names the
  open task; the harness rebuilds the system prompt for the new `--agent`
  ([orchestrator](../orchestrator.md#mode)).
  Workspace change to `worktree` while the task phase is not `idle`: refused (`Note::Busy`),
  since the open task lacks an integration worktree. Change to `in_place` (select or collision
  Confirm) is never refused (owner, 2026-12-09): it is stored, the task kept, and every leftover
  (open task, dirty checkout, integration worktree with work, shared checkout off main, return
  branch not restored) goes into `switch_note` for the next turn's `workspace_switch` line
  (`... Resolve these leftovers yourself: ...`); card line `Note::Handed`; INFO
  `op=thread_settings.switch outcome=handed_to_llm reason=...`. Nothing destructive: a worktree
  with work stays on disk; `return_branch` is restored only when the checkout is clean and not
  shared. An in-place thread's orchestrator turn runs in the repo even when the open task still
  records a `work_dir` (`phase::work_cwd`).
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

## Phase 2 design: in-place workspace (rev 5, 2026-12-07)
Closes G-I1..G-I9. Replaces D6-D8 where they differ. Facts checked at base 8f846f3.

- P0 Signal. Bot passes env `SAENGHARNESS_WORKSPACE=in_place|worktree` to every harness turn
  (orchestrator and base3; `bot::harness::orchestrator_env`). Harness reader
  `shell_guard::in_place()` with a thread-local seam `in_place_for_test` (same shape as
  `main_only_for_test`, `shell_guard.rs:55-73`). Children inherit the env. Plus
  `shell_guard::shared_tree() = main_only() || in_place()`: "children leave changes
  uncommitted, diff base = tree snapshot".
- P1 Turn-end blame (G-I1). Facts: with `full_shell` on (default) the orchestrator's
  `turn_end_tree` returns early (`shell_guard.rs:1478`), so no blame; with it off, child code
  edits in the shared tree would be judged as the orchestrator's. Fix, both settings:
  - When an editing child's `agent` call returns (fg or bg completion), the parent calls the
    existing `shell_guard::excuse(root, paths)` (`:1335`) with the child's changed paths
    (child tree diff vs its spawn snapshot, `brief::diff_facts`). The parent's turn end then
    skips them, as it does for merged files today.
  - While an editing child runs, the orchestrator's own file-tool writes are refused
    (`[guard: workspace]`, "editor <name> running; wait with task_output"), so a child's
    turn-end diff never contains the parent's edits. Read tools and the shell's read-only
    commands stay allowed.
- P2 Main-only seams (G-I2). Each site reads `shared_tree()` instead of `main_only()` where the
  meaning is "no child commit, tree-snapshot diff": `tools/agents.rs:1031` (base tree),
  `:1081` (`main_only_line` brief line, text made neutral: "leave changes uncommitted"),
  `:1693` (seed: in place no seed, the child already sees the tree), `brief.rs:847`
  (`diff_facts`), `shell_guard.rs:531` (child commit/stash refusal). `notebook.rs:319`
  (`merge_base`) and `efficiency.rs:473` (hint) stay main-only; in place handled by P3/P6.
- P3 Review and drift base (G-I3).
  - `review_brief` (`notebook.rs:312-325`): in place, cwd = the parent's tree, diff base = the
    coder's spawn snapshot (`agent_base_tree`), line "diff: `git diff <tree>`" (a tree sha is a
    valid diff base against the working tree).
  - Drift: bot stores `Task.base_tree` at intake (snapshot of the tree, including the owner's
    uncommitted edits at that moment); `drift_brief` (`notebook.rs:243`) and `drift_verdict`
    (`merge.rs:1142`) use `base_tree` when set, else today's branch base.
- P4 Editor lock (G-I4, G-I7 part). Two layers:
  - In process: `tools::editor_lock` (new module) = `Mutex<Option<Editor{agent, since}>>`,
    taken in the `agent` tool before spawn for a non-read-only child, released by a drop
    guard in the spawn's completion path (fg return, bg finish, kill, panic). Not the
    background registry: foreground children never register there (`background.rs:432`).
  - Across threads (rev 4, owner: collisions between threads are the LLM's to handle, P8): no
    blocking lock. Advisory file `<git-common-dir>/saengharness/editors.json` (`{thread,
    session, agent, pid, since}` rows, stale pid rows dropped) is written at take/release and
    only read to name other live editors in the refusal-free notice of P8; it never refuses.
  - Read-only children (`read_only: true`) never take it. base3 children take it too.
- P5 Guard and rule pairing (G-I5).
  - `common/src/policy.rs`: `GUARD_WORKSPACE = "workspace"`, appended to `GUARDS` (10 entries);
    each P1/P4/P6 refusal ends `[guard: workspace]`.
  - Rule text stays unconditional, describing both modes, so the pairing tests
    (`harness/src/roles.rs:814-832`) keep reading one static line per guard:
    - `assets/roles/{coder,writer}.md:10`: "Edit only in your own worktree, or, when the turn
      line says `Workspace: in-place`, in the shared tree inside `files.write` only; never
      stash, reset, checkout or clean there, never commit. [guard: worktree] [guard: workspace]".
    - `assets/roles/orchestrator.md` + `skills/role-orchestrator/SKILL.md`: new `## In-place
      workspace` section (no `cwd`, one editing child at a time and no own file writes while it
      runs, no `merge_branch`/`merge_main`, review in the shared tree, commit at handover per the
      repo's rules) `[guard: workspace]`.
    - `assets/prompts/backend_rules.md:30-36` and `sub_agent_rules.md:36-38`: one exception
      sentence keyed on the per-turn line; `skills/self-repair/SKILL.md:40-41` same.
    - `bot/src/multi_item.rs` block: in place, the "one sub-agent per item in its own worktree"
      paragraph becomes "items run one editor at a time in the shared tree; read-only items may
      run beside it" (bot reads the resolved workspace).
  - Per-turn prompt line (bot): `[Workspace: in-place on branch <b>. One editing sub-agent
    at a time, no cwd, no worktree, no merge_branch/merge_main.]`.
- P6 Tools in place (G-I9). `merge_branch`, `merge_main` stay offered (stable tool list and
  role cards) and return `[guard: workspace]` refusals: `merge_branch` = "in-place: the
  child's changes are already in the tree; accept the item, nothing to merge" and marks the
  agent's accepted items `merged`; `merge_main` = "in-place: no integration branch; commit at
  handover per the repo's rules". Drift review still required before handover. `agent` tool
  description and `bare_refusal` (`worktree.rs:122-130`) get an in-place variant; in place
  `cwd` omitted = the parent's tree, `cwd: "new"` or any other dir is refused.
- P7 Commit and push (G-I6; rev 4, owner 2026-12-07: "commit allowed, push needs the owner's
  card"). In place works on whatever branch is checked out, `main` included.
  - Commit: children never commit (P2). The top-level turn (orchestrator or base3) commits on
    the checked-out branch with no card; R7 already lets the `full_shell` orchestrator commit
    on main (`r7.rs:1372-1376`). The repo's own hooks still run and are never bypassed; a hook
    rejection = fix what it names or leave uncommitted and say so.
  - Push: in place every `git push` of the top-level turn (any branch, any remote) is a new
    approval kind `shell:push_in_place` that always waits for the owner's card, attended or
    unattended (`bypass_approval_wait` never auto-allows it; it joins the kinds that always
    card). Seam: `rule_hook::r7` `"push"` arm (`r7.rs:1339`), checked before `full_push`
    when `SAENGHARNESS_WORKSPACE=in_place`. Children keep `shell:child_push` (refused).
    Owner 2026-12-07: the card key is `shell:push_in_place` with no command hash, and a session
    approval of the push card lasts the whole thread until `!clear` (not one task); see
    [orchestrator Workspace](../orchestrator.md#workspace).
  - This repo's rule changes with it (rev 5, owner 2026-12-07: "change the repo rule to the
    new logic"). Signal = env `SAENGHARNESS_WORKSPACE=in_place`, which the harness turn's shell
    (and so every git hook it runs) inherits (P0).
    - `xtask/src/check_branch.rs` `commit_verdict` (`:143-144`): a direct commit on `main` is
      allowed when the env says `in_place` (INFO line `check-branch ok: in-place commit on
      main`); otherwise unchanged (merge commits only).
    - `check-push` direct-commit check (`check_branch.rs:77`): a push of `main` carrying direct
      commits is allowed when the env says `in_place`; the owner's `shell:push_in_place` card
      (above) is the gate. `behind_main` and the delete-main refusal stay.
    - `AGENTS.md` Git section: "`main` takes no direct commit or push" gains the exception
      "except an in-place thread (Saengharness thread settings): it commits on the checked-out
      branch, `main` included, and pushes only after the owner's push card"; the "Own branch per
      task" rule applies to worktree threads. `docs/dev-scripts.md#check-branch` documents the
      env exception. Tests: `xtask` unit tests for both verdicts with and without the env.
    - Known limit: the env is a convention, not a secret; a shell that sets it by hand passes
      the hook. The push card stays the hard gate (harness side).
- P8/P10 follow-up (2026-12-08): the row at bind time for every repo thread and the safe workspace
  switch are in [workspace-switch](workspace-switch.md).
- P8 Earlier threads of the same repo (G-I7; rev 4, owner 2026-12-07). "Earlier thread" =
  a thread Discord still lists under the repo's parent channel (active + archived,
  `Out::threads`, `out.rs:556`), other than the new one. Discord is the only source of
  existence: a thread deleted in Discord never counts, whatever the bot's DB holds. The bot
  store only maps a listed thread id to its repo and workspace (`thread_settings` +
  `save_pending_repo` rows); a listed thread with no row does not count. Listing failure:
  WARN `op=thread_settings.earlier outcome=listing_failed`, treated as "none" (default
  in-place) and the card says the check failed.
  - Discord check goes through P11 (one function), never a direct `Out` call.
  - Default workspace: `in_place` (config `[thread_settings] workspace = "in_place"`), except
    when an earlier thread of the same canonical repo path exists: default `worktree`, card
    line "earlier thread(s) of this repo: <#mention>...". Always changeable.
  - Picking In-place while an earlier thread of the repo is in place: the card swaps `Start`
    for a confirm button "Allow code collisions and start" (th `ยอมให้โค้ดชนกันแล้วเริ่ม`);
    no refusal. The confirmed choice is stored (`thread_settings.collisions_ok = 1`).
  - The LLM handles collisions: per-turn line `[Workspace: in-place, shared with thread(s)
    <ids>. Other threads may edit this checkout: run git status before editing, never revert
    or commit changes you did not make, stage only your own paths.]`, plus live editors from
    P4's advisory file.
- P9 Bot phase (G-I8). `on_owner_turn_in` and `ensure_integration` (`phase.rs:119,168`) skip
  `integration_worktree` in place; `drop_unused_integration`, `remove_empty_integration`
  already no-op on an empty `work_dir` (test it). Handover notice in place: "changes are in
  `<checkout>` on branch `<b>`, committed: yes/no".
- P10 Workspace store and card. Migration adds `thread_settings.workspace TEXT NOT NULL DEFAULT
  'in_place'` and `collisions_ok INTEGER NOT NULL DEFAULT 0` (existing rows: phase-1 threads
  get `worktree` in the migration, so their behaviour does not change); card gets the Workspace select, enabled in both modes (base3 honours P0/P4
  too); config `[thread_settings] workspace = "in_place"` (the default when P8 finds no earlier
  thread). Switch to `worktree` refused while the task phase is not `idle`; to `in_place` never
  refused, leftovers handed to the LLM (D5).
- P11 One thread-presence function (rev 5, owner 2026-12-07: "one function across the
  system"). Today (base 8f846f3) the bot checks a thread three ways:
  `Out::channel_state` (`out.rs:493`, twilight impl `:1011`, `ChannelState::{Open, Closed, Gone}`) called directly
  from 9 sites that each map the result (`jobs.rs:1108,3631,4271,4412`,
  `claude/limit_live.rs:123`, `kanban_runner.rs:919`, `live_progress/state.rs:684`,
  `out/outbox.rs:135`, `scheduler.rs:152`); `Out::threads` listing (`out.rs:556`, used only by
  `lifecycle::clean_idle_threads` `:1453`); and the `Event::ThreadDelete` handler
  (`lifecycle.rs:1150`).
  - New module `crates/bot/src/thread_presence.rs`, the only caller of the two `Out` calls:
    `presence(out, channel) -> Result<ChannelState, Error>` (logs INFO
    `op=thread_presence.state channel state`, WARN on error) and `listed(out, parent) ->
    Result<Vec<ThreadInfo>, Error>`. Small pure helpers for the repeated mappings:
    `accepts_posts(state)` (= `Open`), `ended(state)` (= `Closed | Gone`), `deleted(state)`
    (= `Gone`).
  - Every site above calls `thread_presence::*` instead of `Out` directly; behaviour per
    site unchanged (each keeps its own `Closed` vs `Gone` meaning through the helper it
    picks). `Event::ThreadDelete` stays the push signal and is not a check.
  - Drift guard: a unit test in `crates/bot/tests/thread_presence.rs` greps `crates/bot/src`
    for `.channel_state(` / `.threads(` outside `out.rs`, `out/` trait plumbing and
    `thread_presence.rs`, and fails on any hit.
  - P8's earlier-thread check = `thread_presence::listed` + `thread_settings` rows.
- Logging: INFO `op=workspace.editor_lock take|release|refused agent holder`,
  `op=workspace.excuse paths=<n>`, `op=orchestrator.workspace in_place base_tree branch`;
  INFO `op=thread_settings.earlier repo threads=<ids> default=<ws>`,
  `op=rule_hook.push_in_place card`; ERROR for an advisory-file IO failure (path, error,
  next = spawn continues, notice omits other editors).
- Open risk: an owner editing the same files during a task; the drift base hides only edits
  made before intake. Card text says so.

Phase 2 implementation plan:
1. W4 harness (P0 reader, P1, P2, P3 harness side, P4, P5 policy const, P6). Files:
   `crates/harness/src/{shell_guard.rs,brief.rs,notebook.rs,tools/agents.rs,tools/merge.rs,
   tools/worktree.rs,tools/editor_lock.rs,tools/mod.rs}`, `crates/common/src/{policy.rs,
   rule_hook/r7.rs,approval.rs}` (P7 `shell:push_in_place`, always-card kind), tests
   in `crates/harness/tests/{tools_agents.rs,merge.rs,shell_guard.rs,brief_wiring.rs,
   notebook.rs}` + `harness/src/roles.rs` pairing tests. Tests: in-place bare editing child
   allowed and `cwd: "new"` refused; second editor refused fg and bg, read-only allowed; lock
   released after kill; advisory file drops stale rows and never refuses; top-level push in
   place = `shell:push_in_place` card even unattended, commit on main not refused by R7;
   child commit refused in place; parent
   turn end (full_shell off) does not blame excused child paths; parent file write refused
   while an editor runs; review brief carries the tree base; drift uses `base_tree`;
   `merge_branch` marks merged, `merge_main` refused; worktree mode unchanged.
2. W5 bot (P0 env, P3 base_tree, P5 prompt line and multi-item text, P8 earlier-thread
   check via `Out::threads` + collision confirm, P9, P10). Tests: listed thread with an
   in-place row = default worktree; thread missing from the Discord listing but in the DB =
   not counted; listing failure = in-place default + card note; confirm button stores
   `collisions_ok`; phase-1 rows migrate to `worktree`.
   Files: `crates/bot/src/{thread_settings.rs,harness.rs,orchestrator/phase.rs,jobs.rs,
   multi_item.rs,router/clicks.rs,lib.rs}`, `config.example.toml`, `crates/bot/tests/{
   thread_settings.rs,orchestrator_phase.rs,components.rs,multi_item.rs}` + fixture. Parallel
   with W4 (disjoint files; contract = env `SAENGHARNESS_WORKSPACE` and notebook `base_tree`
   field name).
2b. W7 bot thread presence (P11): new `crates/bot/src/thread_presence.rs`, the 9 call sites
   and `lifecycle.rs`, test `crates/bot/tests/thread_presence.rs`. Before W5 (W5's P8 uses it);
   files disjoint from W4.
2c. W8 repo rule (P7 rev 5): `xtask/src/check_branch.rs` + its tests, `AGENTS.md`,
   `docs/dev-scripts.md`. Parallel with W4/W7. Verify: `cargo test -p xtask check_branch`.
3. W6 rules and docs (P5 text): `assets/roles/*.md`, `assets/skills/{role-orchestrator,
   self-repair}/SKILL.md`, `assets/prompts/{backend_rules,sub_agent_rules}.md`,
   `docs/orchestrator.md` (`## Workspace`), `docs/dispatch.md`, README row. After W4 (pairing
   tests read the guard const).

Phase 2 verification:
- `cargo test -p harness --test all in_place`
- `cargo test -p harness --test all editor_lock`
- `cargo test -p harness --lib roles`
- `cargo test -p bot --test all thread_settings`
- `cargo test -p bot --test all orchestrator_phase`
- `cargo test -p bot --test all thread_presence`
- `cargo test -p xtask check_branch`
- Manual: Anvil thread, In-place, two-file change: no `-wt` dir, edits on the checked-out
  branch, second editor refused while the first runs, `git push` raises the owner's card;
  a second thread on the same repo defaults to Worktree and In-place asks the collision
  confirm.

## Phase 2 as built (2026-12-07, differences from P0-P11)
- W4: `Task.base_tree` is not a field of `common::orchestrator_turn::Task`; the bot writes it into
  `orchestrator/turn.json` beside the task (`phase::write_task`) and the harness reads it raw
  (`notebook::task_base_tree`).
- W4: an in-place child commit/stash refusal has its own kind `workspace:child_commit` (P2 named no kind;
  main-only keeps `shell:main_only_commit`); routes `workspace:editor_busy|child_cwd|child_commit|no_merge` in
  `guidebook::GUARD_ROUTES`.
- W7: `out.rs` `send_job_result` also goes through `thread_presence` (10 sites, not 9); hot paths
  use `presence_quiet` (DEBUG per lookup).
- Tests were proven by mutation (each turned red with its code reverted), not written red-first.
- W9 (drift D1): `editors.json` was written but never read. Now `editor_lock::take` builds the P8
  notice from live rows of other sessions (`EditorGuard::notice`); the `agent` tool appends it to
  its result (not `send_message`). Test `in_place_spawn_notice_names_other_live_editors`, red first.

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
