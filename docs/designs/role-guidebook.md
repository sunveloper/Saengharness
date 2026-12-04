# Role guidebook, role-aware refusals, routing and capability gaps

Status: built (2026-11-30, integration branch 2026-11-30-153525; owner approved as written: Q1 tool, Q2 report only).

As built (drift review nits):
- A1 brief role-vs-scope check lives in `tools/agents.rs` `unwritable_scope` (before `notebook::brief_check`); judges concrete paths and `<dir>/**/*.<ext>` only (TODO RG.7).
- A2 `Blocked:` lines are built in `brief::blocked_lines` / `violation_blocked` and reach the orchestrator through the attestation and `background::Task::report`.
- A3 D6 notebook note on a gap is the orchestrator's own `notebook note` step (skill), not written by code; the bot needs no kind parse (`bot/src/gate.rs` resumes any kind).
- A4 owner-only pin = `guidebook::OWNER_ONLY`, compared against the computed set; a new owner-only action fails until the const changes. Common test uses a stand-in `offers`; real rows covered by `harness/roles` tests.
- A5 shell kind read from r7 reason wording (TODO RG.6, RG.8). Owner request: one guidebook every LLM can query, every guard
refusal names the role(s) allowed, children report blocks upward, the orchestrator routes to that
role, no dead ends, and a gap no role covers goes to the owner.

## Audit (state at `main` 2026-11-30)

Machine sources exist, but are scattered and not queryable by an LLM:
- Tool rows: `crates/harness/src/roles.rs` `SPECS` (`RoleSpec {tools, prefixes, active, listed}`).
- Write matrix: `common::policy::may_write(role, class)` (`crates/common/src/policy/guard.rs:40`);
  read: `check_read` (`:148`).
- Guard list: `common::policy::GUARDS` (9 ids, roles that state each, `enforced_by`).
- Rule text: `assets/roles/<role>.md`; each role's prompt inlines only its OWN file
  (`prompt.rs:248`). No role sees another role's rights.

Gaps against the request:
- G1 No guidebook. A child cannot learn who may do what; the orchestrator knows it only from
  prose in `role-orchestrator` Workflow 3.
- G2 Refusals do not name an authorized role:
  - soft block `policy_guard::guard_blocked` (`policy_guard.rs:200`): orchestrator `do_instead`
    = `notebook::do_instead` (`notebook.rs:1325`), which always says `coder` (wrong for a
    `docs` write a writer could do, or a read-only check a scout/reviewer does); child
    `do_instead` = fixed "stay inside your write scope ..." text, no role.
  - read deny `[BLOCKED] policy: <class> files are not readable by the <role> role`: no role.
  - brief/merge/language/sub_agent_models `[BLOCKED]` texts: no role.
  - a tool not in the row is never offered; a hallucinated call gets the generic unknown-tool
    error, no role.
- G3 Child-to-orchestrator: a hard stop returns `status: policy_violation` with fields; a soft
  block shows in `brief::Attestation.violations`. Neither carries an authorized role; the
  report schema has no `blocked` field.
- G4 No capability-gap path. Actions no role holds (by design or by accident) have no owner
  escalation besides a free-form `SAENGHARNESS_GATE`. No test proves every action maps to an actor.

Dead ends found (actions no role can do today):
- `secret` read/write: every role denied (intended: owner only).
- `agent_state` / `vcs` file-tool writes: denied (intended: `notebook` tool / git).
- `browser`, `browser_setup`: no role row; reachable only via `agent {agent: "browser"}`
  (orchestrator) — a child has no route but reporting up.
- `gemini-subagent__*`, `roblox__*`: never offered (no actor).
- `push main` in a non-solo repo, deploy, force push: hard-refused for all (owner only).
- `ask_user`, `memory`, `schedule_wakeup`: orchestrator only (child must report up).

## Goals
- One guidebook, derived from the existing sources (no second hand-written table), queryable by
  every role through one small tool.
- Every refusal (every guard, every layer) carries `authorized: [<actor>...]` and `route`.
- Child reports carry their blocks; the orchestrator's next step is computed, not guessed.
- An action whose only actor is `owner` or nobody becomes a capability-gap gate card.
- A test fails when a new tool, class or guard lands with no actor.

## Non-Goals
- Changing who may do what (matrix, rows, guards stay as they are).
- New roles. The design only names gaps; the owner decides on harness work.
- `base3` / `browser` agents (not roles; untouched, as today).
- Inlining the whole guidebook into every prompt (token cost; owner wants small schemas).

## Design

### D1 Actors and actions (`common::policy::guidebook`, new module)
- `Actor` = `Role(Role)` | `Browser` (the `agent {agent:"browser"}` child) | `Tool(&str)`
  (`notebook`, `git` via the merge tools) | `Owner`.
- `Action` = `Tool(name)` | `Write(Class)` | `Read(Class)` | `Guard(id, kind)` where `kind` names
  the guarded operation (e.g. `shell:push_main`, `merge:main`, `brief:free_prompt`).
- `authorized(action, ctx) -> Vec<Actor>`, pure:
  - `Tool(n)`: every role whose `RoleSpec::offers(n)`; `browser*` -> `[Browser]`;
    never-offered names -> `[Owner]`.
  - `Write(c)`: roles with `may_write(r, c)` in `Allow | Scoped`; `agent_state` -> `[Tool("notebook")]`;
    `vcs` -> `[Tool("git")]`; `secret` -> `[Owner]`.
  - `Read(c)`: roles where `check_read` allows; `secret` -> `[Owner]`.
  - `Guard(id, kind)`: a small static table `GUARD_ROUTES` (one row per refusal kind each guard
    emits; e.g. `worktree:edit_in_parent` -> coder in own worktree, `shell:push_main_non_solo`
    -> Owner, `merge:main` -> `merge_main` tool of orchestrator).
- Order: least-privileged capable role first (scout < reviewer < writer < coder < orchestrator),
  then `Browser`, `Tool`, `Owner` last.
- `entry(role) -> RoleCard {may: [...], may_not: [{action, authorized}]}` renders the guidebook
  for one role; `table()` renders all five.

### D2 Universal access: tool `role_guide`
- Added to `roles::BASE` (every role). Schema: `{role?: <id>, action?: string}`.
  - no args: the caller's own card plus a one-line index of the other roles.
  - `role`: that role's card.
  - `action` (a tool name, `write:<class>`, `read:<class>`, `path:<file>` classified via
    `Class::of`, or a guard kind): `{authorized, route}`.
- Text from D1 only, so it cannot drift from enforcement. English.
- Prompt: one line under `# Role rules`: "Ask `role_guide` who may do an action before you try it."
  No table inlined.

### D3 Role-aware refusals (every guard)
- One helper `policy_guard::route(action, caller, session_dir) -> Route {authorized, next}`
  used by every refusal builder: `guard_blocked`, `hard_output`, read `[BLOCKED]`, `brief`,
  `merge`, `language`, `sub_agent_models`, unknown/unoffered tool.
- Each refusal JSON/text gains `"authorized": ["writer","coder"]` and `"next"`:
  - caller is a child: `"report_blocked"` (report it up; do not retry).
  - caller is orchestrator, first actor is a role/browser: a concrete delegation line
    (replaces `notebook::do_instead`; keeps its revision-to-owner-agent branch when an active
    item's scope holds the path).
  - first actor is `Tool(x)`: `"use <x>"`.
  - only `Owner` (or empty): `"capability_gap"`.
- Unoffered tool call: the dispatcher returns `[BLOCKED] tools: <name> is not offered to the
  <role> role; authorized: [...] [guard: tools]` instead of the generic error.

### D4 Child reporting (routing up)
- `SAENGHARNESS_REPORT` gains optional `blocked: [{action, targets, authorized, guard}]`.
- `brief::Attestation` fills it from the child's `soft_blocks.jsonl` and, on a hard stop, from
  the violation line, so it is present even when the child forgets (system-attested, like
  `violations` today). The child's role skill `## Report` names the field.

### D5 Orchestrator routing
- `agent` result rendering adds `Blocked:` lines with `next` from D3 computed for the
  orchestrator (e.g. `delegate write:source src/x.rs to coder`).
- `role-orchestrator` skill Workflow gains step "Route": each `Blocked:` line becomes a new item
  or a revision for the authorized role; never retried by the blocked child.
- Brief guard check (`notebook::brief_check`): a brief whose `files.write` holds a path the
  target role cannot write is refused with `authorized` (today a writer briefed on `src/` hits the
  guard only after spawn).

### D6 Capability gap escalation
- `next: "capability_gap"` (only `Owner` or nobody) on the orchestrator side: the refusal text
  tells it to end with `SAENGHARNESS_GATE {..., "kind": "capability_gap"}` naming the action, the
  roles checked and the harness change needed. The bot renders it like other gate cards
  (`docs/gate.md`); a new `kind` only, no new card type.
- A child never gates; it reports (D4); the orchestrator raises the gap.
- Notebook: `note` on the item, item status stays until the owner answers.

### D7 Coverage (no dead ends)
- Test `common/policy::every_action_has_an_actor`: every tool name from every `RoleSpec` row plus
  `tools::all_with` built-ins/host names, every `Class` × read/write, every `GUARD_ROUTES` kind ->
  `authorized` non-empty.
- Test `guidebook::owner_only_actions_are_the_known_list`: the set routed only to `Owner` equals a
  pinned list (`secret`, `push main non-solo`, deploy, force push, `gemini-subagent__*`,
  `roblox__*`); a new owner-only action fails until the list is updated deliberately.
- Test per refusal builder: its output holds `authorized` equal to `authorized(action)`.

## Implementation plan
1. W1 `common`: `crates/common/src/policy/guidebook.rs` (+ `policy.rs` export), `GUARD_ROUTES`;
   tests `crates/common/tests/policy.rs` (D1, D7). No harness change.
2. W2 `harness` tool: `crates/harness/src/tools/role_guide.rs`, `roles.rs` BASE + row tests,
   `prompt.rs` one line; tests `crates/harness/tests/roles.rs`, `system_prompt` (D2).
   Depends on W1.
3. W3 refusals: `policy_guard.rs` `route`, `guard_blocked`, `hard_output`, read block;
   `tools/notebook.rs` `do_instead`; `tools/agents.rs`, `tools/merge.rs`,
   `tools/sub_agent_models.rs` refusal texts; `run.rs` unoffered-tool refusal; tests
   `policy_guard`, `policy_strikes`, `tools_agents` (D3). Depends on W1.
4. W4 reporting + routing: `brief.rs` report/attestation `blocked`, `agents.rs` result
   rendering, `notebook::brief_check` role-vs-scope check, `assets/skills/role-*/SKILL.md`
   Report/Route steps; tests `brief`, `tools_agents` (D4, D5). Depends on W3.
5. W5 gap: refusal `next: capability_gap` text, `docs/gate.md` kind, bot gate kind parse if it
   filters kinds; tests (D6). Depends on W3.
6. Docs in each item: `docs/orchestrator.md` (Roles, Guard engine, Brief and report),
   `TODO.md` section, README row unchanged (orchestrator link already).

W2 and W3 run in parallel after W1 (disjoint files). W4 and W5 after W3 (W5 touches only
`policy_guard.rs` text + gate docs; W4 brief/agents/skills; disjoint, parallel).

## Verification
- `cargo test -p common --test policy guidebook`
- `cargo test -p harness --test roles`, `--test system_prompt`, `--test policy_guard`,
  `--test policy_strikes`, `--test tools_agents`, `--test brief` (targets confirmed per brief
  before spawn).
- `cargo xtask gate` (pre-commit).

## Open questions for the owner
- Q1 Tool vs prompt: `role_guide` tool (+~1 schema per role, chosen) or a compact guidebook block
  inlined in every prompt (no tool call, ~1-2 KB per turn).
- Q2 Should a child be allowed to ask the orchestrator mid-turn (new channel), or only report at
  turn end (chosen: report only; keeps the child loop simple).
