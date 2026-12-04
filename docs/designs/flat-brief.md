# Design — flat brief keys on `agent`/`send_message`, and a per-profile orchestrator opt-out

Status: proposed 2026-12-03 (owner gate: options 1+4). Follows
[output-limit-retry](output-limit-retry.md) Parts B/C, which stop the loop but do not make the
model send the brief.

## Evidence (measured 2026-12-03)

- Thread `TH35`, job `baecadda`, orchestrator on `opencode_glm53flash` (tier 1),
  build with Parts B/C: 4 `agent` calls, each `received keys: [agent, cwd, description]`, then
  `op=agent.missing_task_stop` (`run.rs:1586`) ended the run.
- `traces/job_baecadda.jsonl` usage deltas: the first `agent` step emitted 1408 output tokens,
  ~1250 of them reasoning (5054 chars) that planned the whole brief; the retries 48/65/68. The
  brief was never generated, so this is not a decoder drop (H2 already ruled out, triage item 29).
- The model's own reasoning: "The call went out without the brief (truncated). Resend with full
  brief." It resent the same 3 keys, ignoring `Example of a valid call:` (Part C).
- Schema (`tools/agents.rs` `AgentTool::def`, `brief_schema` ~1435): `brief` is
  `{type: object, description: "..."}` with no `properties`; `required` = `[description]`.
  The keys the model did send are flat strings; the one it dropped is the only free-form object.
- Hypothesis (suspected, not proven): a small model reliably fills flat typed keys and skips a
  property-less optional object. Verification below measures it on the same model.

## Goals

- G1: an orchestrator can send the brief as flat top-level keys of `agent`/`send_message`
  (`work_item`, `kind`, `goal`, `context`, `files`, `acceptance`, `constraints`, `report`,
  `revision`, `persona`, `specialty`); the harness folds them into the same brief object the
  existing checks (`check_brief`, attestation, rendering) already take. No downstream change.
- G2: the nested `brief: {...}` form keeps working (alias, out of the schema), so older prompts
  and saved examples do not break.
- G3: a profile can declare it must not run as the orchestrator; a thread on such a profile
  resolves to Direct mode through the one mode resolver, and every renderer shows it.

## Non-Goals

- No change to the brief's content rules, `check_brief`, roles, guards or the Part B stop.
- No model auto-switch (orchestrator on another profile): Direct mode on the same profile only.
- No schema `required` change (`prompt` children such as `browser` have no brief).

## Design

### Part 1 — flat brief keys (`crates/harness/src/tools/agents.rs`)

- `const BRIEF_KEYS: [&str; 11] = ["work_item", "kind", "goal", "context", "files",
  "acceptance", "constraints", "report", "revision", "persona", "specialty"]`.
- `fn fold_flat_brief(input: &Value, issues) -> Option<Value>`: collects the `BRIEF_KEYS` present
  (non-null) at top level into one object. In `prompt_or_brief`:
  - flat keys and nested `brief` both present: issue `send the brief keys at top level or inside
    brief, not both`.
  - flat keys present: they are the brief (`specialty` keeps its current alias meaning).
  - `prompt`/`message` plus flat keys: the existing "send `prompt` or `brief`, not both" issue.
- `missing_task(input)` also returns `false` when any flat brief key is present, so Part B's
  streak and stop see a flat brief as a task.
- Schema: `brief` leaves `properties` (stays accepted, like `specialty` today via `aliases()`);
  the flat keys enter `properties` with types (`work_item`/`kind`/`goal`/`persona`/`specialty`
  string, `context`/`constraints` array of string, `files`/`report`/`revision` object,
  `acceptance` array of object `{id, criterion, verify}`). The shape text of `brief_schema`'s
  description moves to one short line on `work_item` ("role child: set these keys instead of
  `prompt`"). Size budget: the `agent` + `send_message` schemas grow at most 300 bytes together
  over today (measured in a test, see plan step 2).
- `example()` for `agent`/`send_message` and `example_brief`: the flat form, so Part C's
  `Example of a valid call:` teaches the flat shape.
- Role prompts: `assets/skills/role-orchestrator/SKILL.md` (Workflow 3, Brief 1, Merge 3) and
  `assets/roles/orchestrator.md` (the `brief` guard line) say "the brief keys at top level of the
  call" and show the drift example flat. Prompt text stays English.

### Part 4 — profile opt-out (`orchestrator = false`)

- `crates/common/src/config/profiles.rs`: `pub const ORCHESTRATOR_KEY: &str = "orchestrator";`
  `Profile.orchestrator: bool` (absent = `true`; non-bool = config error, like `tier`).
- `config.example.toml`: `orchestrator = false` in `[profile_opencode_glm53flash]` with a one-line
  comment (job `baecadda`); install repair copies the key to the owner's `config.toml`.
- One resolver: `crate::orchestrator::mode(enabled, backend, lead, card, profile_ok)` — a fifth
  input, `false` = Direct. `Backends::agent_mode` resolves the thread's profile with
  `profiles::profile_for` (same call the turn already uses) and passes `profile.orchestrator`;
  a resolve error keeps today's behavior (`true`) and logs WARN `op=agent_mode
  reason=profile_unresolved`. Forced Direct logs INFO `op=agent_mode reason=profile_opt_out
  profile=<name>` (same shape as the `card_thread` line).
- Renderers: the job card model line and `harness_turn` read `agent_mode` already (jobs.rs:651,
  :2454, harness_turn.rs:689). `orchestrator::dashboard_line(enabled, backend)` takes the
  resolved `profile_ok` too, so the dashboard `🎼 Mode` line matches (AGENTS.md "UI state comes
  from one source": one test asserts the dashboard line and `agent_mode` agree on an opted-out
  profile while `[orchestrator] enabled = true`).

## Implementation plan

1. `crates/harness/src/tools/agents.rs`: `BRIEF_KEYS`, `fold_flat_brief`, `prompt_or_brief`,
   `missing_task`, examples. Tests in `crates/harness/tests/tools_agents.rs`:
   `flat_brief_keys_fold_into_the_brief` (same `AgentArgs.brief` as the nested form),
   `flat_and_nested_brief_together_are_refused`, `flat_brief_with_prompt_is_refused`,
   `missing_task_is_false_for_a_flat_brief`, existing `example_` tests updated to the flat form
   (still pass the real brief validation). Verify: `cargo test -p harness --test all tools_agents`.
2. Same file, schema: flat properties, `brief` out of `properties` into `aliases()`. Test
   `agent_schema_size_stays_in_budget` (serialized `agent` + `send_message` parameters <= today's
   bytes + 300; today's number measured and pinned in the test). Verify: same command.
3. `crates/harness/tests/agent_loop.rs`: a fake-provider orchestrator run with one flat-brief
   `agent` call reaches the brief check (no missing-task error, no stop). Verify:
   `cargo test -p harness --test all agent_loop`.
4. `assets/skills/role-orchestrator/SKILL.md`, `assets/roles/orchestrator.md`: flat wording and
   example. Verify: `cargo xtask gate --only check-lang`, existing prompt tests
   (`cargo test -p harness --test all role` if they pin the text; coder greps for them).
5. `crates/common/src/config/profiles.rs`: `ORCHESTRATOR_KEY`, field, parse, error. Tests in its
   `mod tests`: absent = true, `false` parsed, `"no"` rejected. Verify:
   `cargo test -p common profiles`.
6. `crates/bot/src/orchestrator.rs`, `crates/bot/src/backends.rs`, the dashboard caller of
   `dashboard_line`: fifth input, logs. Tests: `mode` table test gains the opt-out row; the
   renderer-agreement test above. Verify: `cargo test -p bot orchestrator`.
7. `config.example.toml` key + comment; `cargo xtask check-config`.
8. Docs: `docs/orchestrator.md` (delegation: flat keys; mode resolver: profile opt-out),
   `docs/harness.md` (agent tool input), `docs/config.md` (profile keys: `orchestrator`),
   `docs/llm-feedback-triage.md` item 29 (#1: flat keys + opt-out), README only if a row states
   the brief shape (grep).

Verification for the whole change: the commands of steps 1-7.

## Live check (after owner reinstall, optional)

- Turn on `opencode_glm53flash` with the opt-out removed by hand in `.dev\` config: count
  `agent` calls with flat keys vs `received keys` errors in `traces/job_<id>.jsonl`. Confirms or
  refutes the Part 1 hypothesis; with the opt-out on, the thread shows `Direct` and never calls
  `agent` with a brief.

## Risks

- Part 1 hypothesis may be wrong for this model: Part 4 still keeps it out of the orchestrator
  role, and Part B still stops a loop.
- Flat keys collide with a future top-level `agent` key named like a brief key (`kind`,
  `files`): none today; a test lists the `agent` properties and fails on a duplicate.
- The schema grows slightly every turn (budget pinned at +300 bytes).
- `profile_for` reads `config.toml` per mode resolve: already done per turn; `agent_mode` is called
  2-3 times per job, cost is one small file read each.
- Work split: Part 1 (harness + assets) and Part 4 (common + bot + config) touch disjoint files:
  two coder items, in parallel.
