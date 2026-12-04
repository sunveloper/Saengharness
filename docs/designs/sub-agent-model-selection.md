# Sub-agent model selection (Anvil orchestrator)

Status: built 2026-11-28 (owner approved the design; W1-W3 merged on branch 2026-11-28-191616). Owner request 2026-11-28. Evidence: scouts S1-S3 (read-only), orchestrator spot reads. As-built differences: [As built](#as-built-drift-review-2026-11-28).

## Goals
- G1 Remove the dashboard 🧩 Sub agent screen and its config keys. With no approved mapping, a sub-agent runs the parent's `provider`/`model`/`effort` (today's behavior when the pick is empty).
- G2 Model tiers: optional `tier = N` in `[profile_*]`, compared only inside one provider. Effort order: one global ladder, `low < medium < high < xhigh < max < ultra`.
- G3 Capability ceiling for orchestrator proposals. Same provider only, `tier <= own tier`, `effort <= own effort`. Enforced twice by one pure function: once for the prompt option list, once for tool validation.
- G4 Single-option bypass. When the ceiling leaves 1 `(profile, effort)` combination: no prompt section, no tool, every child runs that combination.
- G5 New orchestrator-only batch tool `set_sub_agent_models`: `{role -> {model, effort}}` in one call. It can be called again at any time.
- G6 (amended 2026-11-29, [per-role cards](sub-agent-models-per-role-cards.md)) One Discord card per proposed role, all posted at once. The owner may edit each role to any valid `provider`/`model`/`effort`, with no ceiling, then approve; there is no reject. The tool blocks until every card is approved or times out; an unanswered role runs the proposal. The result returns the active mapping.

## Non-Goals
- Non-orchestrator Anvil threads (main agent `base3`). They keep the per-call `profile` argument of `agent` and get no default (inherit the parent). No tool, no card.
- Claude CLI / agy CLI backends. The lead `apply_sub_model` (`crates/bot/src/lead/mod.rs:938`) is untouched.
- Price-based or automatic tiering, and fetching model lists from providers.
- A running child does not change model mid-run. A new mapping applies to the next `agent` spawn and (owner 2026-11-29, gate A) to the next `send_message` resume of an existing child.

## Decisions
- D1 (owner 2026-11-28) Tier is `[profile_*] tier = N`, an integer where higher = stronger. Defaults live in `config.example.toml`. Comparison happens only inside one provider. A profile without `tier` is a candidate only as itself, when it is the orchestrator's own profile.
- D2 (amended 2026-11-29; superseded 2026-12-03: cards now post on unattended turns too, see [per-role cards](sub-agent-models-per-role-cards.md)) Unattended turns (`!goal`, schedule; `SAENGHARNESS_APPROVAL_MODE=unattended`) post no card; the proposal applies at once: `[APPROVED] sub-agent models (proposal applied: unattended)`.
- D3 (default, revise to change) Non-orchestrator threads: see Non-Goals.
- D4 (default, revise to change) Lifetime: the mapping lives in the thread's session dir (`<session>/sub_agents.json`). It lasts until the thread's Anvil session is reset, which deletes it.
- D5 Roles that can be mapped: `scout`, `coder`, `reviewer`, `writer`, `browser`. These are the children the orchestrator may start (`crates/harness/src/tools/agents.rs:346-356`; `common::policy::Role` minus `Orchestrator`, plus `browser`).
- D6 In the tool, `model` holds a profile key (for example `cc_sonnet`), not a wire model id. Profile keys are unique; model ids repeat across providers (`claude-haiku-5-5` is on cc, claude_api and opencode_go).
- D7 Single-option bypass beats a stored mapping. While the bypass holds, `sub_agents.json` is kept on disk but not applied. It applies again once the ceiling widens. This follows the request literally ("automatically run all sub-agents with that single model/effort").
- D8 The orchestrator's `agent` schema loses `profile`. Otherwise a per-call profile would get around both the ceiling and the owner. A non-orchestrator parent keeps it.
- D9 Approval timeout reuses `[anvil] approval_timeout_s` (`common::approval::TIMEOUT_DEFAULT_S` 300, clamped 30..3600). No new key.

## Codebase impact (as found)
- Config (S1, S2):
  - `crates/common/src/config/profiles.rs:24-30,97-106,179-184`: `SUB_AGENT_PROFILE`, `SUB_AGENT_EFFORT`, `Catalog::{sub_agent_profile, sub_agent_effort}`, parse.
  - `crates/common/src/config/picks.rs:67-78`: `RUNTIME_PICKS` (10 entries).
  - `config.example.toml:203-212`.
  - `Profile` (`profiles.rs:84-93`) has no tier.
  - Effort ladders: `[provider_*] efforts` in ladder order (`profiles.rs:33,60`). Resolvers `bot::profiles::{offered_efforts, effort_ladder}` (`crates/bot/src/profiles.rs:100-120`). Display list `bot::backend_taxonomy::EFFORTS` (`:144-153`).
- Bot resolvers (`crates/bot/src/profiles.rs`):
  - `sub_agent_rows` :185, `sub_agent_pick` :200, `sub_agent_profile` :216.
  - `set_default`, which also writes `sub_agent_profile` (:320-337).
  - `set_sub_agent*` :360-464, `sub_agent_resolved` :388, `snapshot_sub_agent` :440, `sub_agent_effort` :527.
- Dashboard (`crates/bot/src/dashboard.rs`):
  - custom ids `sub_provider|sub_model|sub_effort` :94-99, routes :590-592;
  - `sub_agent_message` :298 (DB column `sub_agent_message_id`, `crates/bot/src/lib.rs:270`);
  - `paint_all` snapshot :347-378, `paint_sub_agent` :410-436;
  - `store` / `store_sub_agent` / `clear_sub_agent` :947-974;
  - handlers :1340-1391, `sub_agent_screen` / `sub_agent_components` :1576-1663.
- Bot to harness env:
  - `SAENGHARNESS_AGENT_PROFILES` (JSON `{profile: {model, env}}`) and `SAENGHARNESS_AGENT_DEFAULT_PROFILE` (`crates/bot/src/harness.rs:122-127,319`);
  - built by `harness_turn::agent_env` (`crates/bot/src/backends/harness_turn.rs:212-236`, call :489);
  - child feedback resolver `resolve_child_profile` (`harness.rs:537-548`);
  - progress head `Backends::sub_agent_head` (`crates/bot/src/backends.rs:738-767`; callers `jobs.rs:309,477,1985`).
- Harness `agent` tool (`crates/harness/src/tools/agents.rs`):
  - `PROFILES_ENV` :30, `DEFAULT_PROFILE_ENV` :35, `PROFILE_ENV_NAMES` (strips `SAENGHARNESS_LLM_EFFORT` and others) :47-54;
  - `default_profile_from` :91-108, `resolve_meta` :112-150;
  - schema with no `effort` :745-775; `spawn` applies profile env :450-477.
- Orchestrator tools and prompt:
  - `roles::ORCHESTRATOR_TOOLS` (`crates/harness/src/roles.rs:60-84`);
  - orchestrator-only push in `tools::all_with_requestable` (`crates/harness/src/tools/mod.rs:231-238`), then `retain(spec.offers)` :257-267;
  - role block in `prompt::build_with` (`crates/harness/src/prompt.rs:245-264`).
- Approval pipeline to reuse (S3):
  - files `<session>/approvals/<id>.{request,decision,card}.json` (`crates/common/src/approval.rs:104-162`; first writer wins);
  - `Gate::ask` / `wait` with heartbeat and timeout race (`crates/harness/src/approval.rs:391-557`);
  - stdout events seen by the bot `Watch` (`crates/bot/src/approval_card.rs:62-151`, wired at `backends.rs:245-254`);
  - 3-button card `approval_card::card` (:248-299); owner-only click `router/clicks.rs:446-487`;
  - boot expiry `expire_at_boot` (:619).
  - Gaps: `DecisionKind` has no payload (`approval.rs:41-47`); keys must be `bundle:|tool:|shell:` (`approval.rs:93-102`).
- Tool calls in one model response run one after another (`crates/harness/src/run.rs:1271`). So the blocking tool keeps the orchestrator from spawning any child until it returns.
- Tests, smokes and docs that reference the 🧩 pick: list in S1. Main ones:
  - `crates/bot/tests/{dashboard,profiles,backends,live_progress_sub_agents}.rs`
  - `crates/common/tests/{config_picks,config_profiles}.rs`
  - `crates/harness/tests/tools_agents.rs`
  - `tests/smoke_{dashboard_picks,pick_persist,harness_agents,config_writer,edit_priority,orchestrator_mode}.rs`
  - smokes that `env_remove("SAENGHARNESS_AGENT_DEFAULT_PROFILE")`
  - `docs/{config,dashboard,harness,progress,llm-feedback,smoke-checks}.md`

## Design

### Tiers and effort order
- `[profile_*] tier`: a non-negative integer, `common::config::profiles::TIER_KEY = "tier"`, field `Profile.tier: Option<u32>`.
  - Absent or blank = `None`. A bad value (not an integer, negative) is a config error, the same way `context_tokens` is handled.
  - The keys generator and `check-config` skip pair sections (`docs/config.md:38`), so `tier` needs no `keys::` entry.
  - Boot repair adds a missing `tier` sub-key to example-named profile sections (`crates/common/src/config/repair.rs:236-253`); a step-1 test proves it.
- Effort order: `common::config::profiles::EFFORT_ORDER = ["low","medium","high","xhigh","max","ultra"]`, `effort_rank(&str) -> Option<usize>`.
  - Every provider ladder is an ordered subset of it. A test asserts that `bot::backend_taxonomy::EFFORTS` keys equal `EFFORT_ORDER`, so there is one source.
  - An unknown effort string has no rank. It is never valid in an orchestrator proposal.
- Default tiers (`config.example.toml`; the order is the `backend_taxonomy::ANVIL_PROVIDERS` display order, strongest first; the owner may edit them):
  - cc and claude_api: `*_fable` 4, `cc` / `claude_api` (Opus) 3, `*_sonnet` 2, `*_haiku` 1
  - deepseek: `deepseek_pro` 2, `deepseek` 1
  - zai: `glm53` 3, `glm53flashx` 2, `glm53flash` 1
  - opencode_go (owner to confirm): `opencode_grok47` 3, `opencode_dspro` 3, `opencode_kimik31pro` 3, `opencode_kimik3` 2, `opencode_haiku55` 2, `opencode_glm53flash` 1, `opencode_go` 1
  - grok: `grok` 4, `grok47fast` 3, `grok46` 2, `grok45` 1
  - chatgpt: `chatgpt` 10, `chatgpt62astra` 9, `chatgpt61terra` 8, `chatgpt61sol` 7, `chatgpt6astra` 6, `chatgpt6sol` 5, `chatgpt6luna` 4, `chatgpt56sol` 3, `chatgpt56terra` 2, `chatgpt56luna` 1
  - agy: `agy_neon` 4, `agy_argon` 3, `agy_hydrogen` 2, `agy` (3.8 Flash) 1
  - llamacpp: none (a single profile, so it is always bypass)

### Data the harness gets (bot side, `harness_turn::agent_env`)
- `SAENGHARNESS_AGENT_PROFILES` gains three fields per profile (harness side: `serde(default)`, so an older bot still parses):
  `{"<profile>": {"model": "...", "env": {...}, "provider": "cc", "display": "Sonnet 5.5", "tier": 2, "efforts": ["low","medium","high","xhigh","max"]}}`
  - `efforts` = `bot::profiles::offered_efforts(provider, model)`, which already holds the agy per-model filter. Empty = the profile has no effort dimension.
  - The offered set stays every resolving profile (`sub_agent_rows`), because the owner may pick any of them.
- New env `SAENGHARNESS_AGENT_PARENT_PROFILE` = the profile key this thread runs (the one `harness_turn` resolves). The parent's effort is the `SAENGHARNESS_LLM_EFFORT` already set from the effort pin. Absent = no ceiling can be computed, which means bypass.
- `SAENGHARNESS_AGENT_DEFAULT_PROFILE` is removed from both sides.

### Ceiling: one pure function (harness, `tools/sub_agent_models.rs`)
`options(parent: &str, parent_effort: Option<&str>, offered: &Profiles) -> Vec<Choice{profile, efforts: Vec<Option<String>>}>`:
1. Look up the parent `P` in `offered`. Missing: return `[]` (bypass, WARN `op=sub_agent_models outcome=no_parent`).
2. Candidates:
   - always `P` itself;
   - plus, when `P.tier` is `Some(t)`, every profile `c` with `c.provider == P.provider`, `c.tier == Some(tc)` and `tc <= t`;
   - an untiered non-parent profile is never a candidate (D1).
3. Efforts per candidate:
   - parent effort `None`, or no rank: `[None]` only;
   - otherwise `c.efforts` filtered to `rank(e) <= rank(parent_effort)`; `c.efforts` empty: `[None]`;
   - a candidate left with no effort is dropped.
4. `count = sum(efforts.len())`. `count <= 1` means bypass. The parent's own `(P, parent_effort)` is always valid, so the single option is the baseline.

Both the prompt list and the proposal validation call `options()`. The tool is registered only when `count >= 2`.

### Tool `set_sub_agent_models` (orchestrator only)
Schema (built per run; the enums come from `options()`):
```json
{
  "type": "object",
  "properties": {
    "roles": {
      "type": "object",
      "description": "role -> {model, effort}; roles left out keep their active entry",
      "propertyNames": {"enum": ["scout", "coder", "reviewer", "writer", "browser"]},
      "additionalProperties": {
        "type": "object",
        "properties": {
          "model": {"type": "string", "enum": ["<candidate profile keys>"]},
          "effort": {"type": "string", "enum": ["<union of candidate efforts>"]}
        },
        "required": ["model"],
        "additionalProperties": false
      },
      "minProperties": 1
    },
    "reason": {"type": "string", "description": "one line per role on why; shown on the card"}
  },
  "required": ["roles"]
}
```
Server validation, all or nothing; nothing is posted when it fails:
- each role is one of D5;
- `model` is a candidate key;
- `effort` is in that candidate's efforts. Left out: valid only when that candidate's efforts are `[None]`.

Failure returns `[BLOCKED] set_sub_agent_models: <role>: <why>. Allowed: <model: efforts; ...>`, plus ERROR log `op=sub_agent_models outcome=refused role= model= effort= parent= parent_effort= next=not_posted`.

Run:
- (amended 2026-11-29: one request per role, `key = "models:<role>"`, asked concurrently; unattended applies the proposal; [per-role cards](sub-agent-models-per-role-cards.md)) `Gate` request with `key = "models:<sorted roles>"` (new key prefix; never cached in grants), `kind = "sub_agent_models"`, `payload = {proposal, active, parent: {provider, model, effort}}`.
- Then block in the existing `wait` (heartbeats, timeout race).
- Unattended: no request; the result goes straight to `[NO_DECISION] unattended`.

Result (English; the orchestrator reads it):
- Approved:
  `[APPROVED] sub-agent models (owner edited: coder) - active: {"scout":{"provider":"cc","model":"cc_haiku","effort":"low"},...,"*":{"provider":"cc","model":"cc","effort":"high"}}`
  `"*"` = the baseline for roles that have no entry.
- Reject / timeout / unavailable / unattended:
  `[REJECTED|NO_DECISION] <why> - active: {...}` (the previous mapping, else only `"*"`).
- (amended 2026-11-29) `[REJECTED]` is gone: a role not approved by the owner runs its proposal, head `[APPROVED] sub-agent models (owner edited: a; proposal applied: b timeout)`; only a failed `sub_agents.json` write gives `[NO_DECISION] unavailable`.

### Owner decision protocol (`common::approval`, backward compatible)
- `Request` adds `kind: String` (`serde(default)` = `"tool"`) and `payload: Option<serde_json::Value>`.
- `Decision` adds `payload: Option<serde_json::Value>`.
- Approval = `DecisionKind::Once` + `payload = {"roles": {role: {"profile","effort"}}, "edited": [roles]}`.
- `Reject`, `Timeout` and `Unavailable` are unchanged.
- The key check accepts the `models:` prefix.
- Old request and decision JSON without these fields still parses (test).
- On `Once`, the harness re-validates the payload. It checks only `profile` in `offered` and `effort` in that profile's `efforts` (or `None` when empty): no ceiling, no same-provider rule (G6). An invalid payload counts as `Unavailable` and is logged at ERROR.

### Session mapping store
- `<session>/sub_agents.json`, written atomically (temp file + rename). The harness owns it; it is the orchestrator's session dir:
  `{"version":1,"roles":{"coder":{"profile":"cc_sonnet","effort":"high","by":"owner|proposal","at":<ms>}}}`
- Approve merges the approved roles into the stored roles. Roles not in the call are kept, including owner entries above the ceiling.
- The thread's Anvil session reset deletes it (D4): `bot::session::SessionStore::arm_force_new` (`crates/bot/src/session.rs`, `!harnessnew`) no longer removes it (A6); `!harnessnew` calls `SessionStore::forget_sub_agent_models` after arming, which removes `sub_agents.json`. A context rollover (a fresh `main.json` from `--force-new` armed by the bot) keeps the mapping. `!clear` deletes the thread, so the session dir goes with it.

### Spawn resolution (`agents::resolve_meta` / `spawn`)
Order for a child of an orchestrator parent:
1. Bypass (`count <= 1`): baseline.
2. Else `sub_agents.json[role]`. Its profile must still be in `offered`. If it is gone: baseline, plus WARN `op=agent outcome=mapping_profile_gone role= profile= next=baseline`, plus one line in the `agent` result.
3. Else baseline.

Rules:
- A non-orchestrator parent: the per-call `profile` argument, else the parent.
- `Meta` gains `effort: Option<String>`. `spawn` applies the profile env, then sets `SAENGHARNESS_LLM_EFFORT` to `Meta.effort`, or removes it when `None` and the profile differs from the parent.
- Baseline = inherit the parent env unchanged (today's empty-pick path).
- `agent.json` and the agent start event carry `profile` and `effort`. `Backends::sub_agent_head` and `resolve_child_profile` read that effort instead of `sub_agent_effort`.
- INFO `op=agent outcome=resolved role= profile= effort= source=mapping|baseline|bypass|arg`.

### Prompt section (orchestrator role, only when `count >= 2`; English)
- The system prompt is built once per session and stored (`crates/harness/src/prompt.rs:1`), so a section there would go stale: the ceiling and the active mapping change between turns.
- The section is therefore added to each turn's user prompt, next to the Notebook digest (`notebook::turn_prompt`, `crates/harness/src/run.rs:927`), and rebuilt every turn. The tool list is built per turn too.
```
## Sub-agent models
Children run your own model (<parent profile>, effort <e>) unless a mapping is active. Before your
first `agent` call, and whenever the work changes, call `set_sub_agent_models` once with every role
you will start: the cheapest option that fits each role's work. The owner reviews it on a card and
may change any role; the call waits for that and returns the active mapping, which is final.
Options (model = profile key: efforts):
- cc (Opus 5.5, tier 3): low, medium, high
- cc_sonnet (Sonnet 5.5, tier 2): low, medium, high
Active: coder -> cc_sonnet/medium (owner); other roles -> baseline.
```

### Discord card (bot, new `crates/bot/src/models_card.rs`)
Amended 2026-11-29 by [per-role cards](sub-agent-models-per-role-cards.md): one card per role (no role select, 4 rows), buttons `Approve` / `Reset` only, no `Reject`; timeout / unavailable = the proposal runs. The text below is the original single-card design.
- `approval_card::Watch` sends requests with `kind == "sub_agent_models"` to `models_card::post`. Other kinds go to the existing card unchanged.
- The card's text follows the UI language (`t!(th, en)`). It shows one line per role (role, provider, model display, effort, then `proposed`, `edited`, or `current: …`), the orchestrator's `reason`, and the deadline.
- Draft state: `<session>/approvals/<id>.draft.json` = `{roles: {role: {profile, effort}}, selected_role, provider_page, model_page}`. It starts as the proposal.
- Components, exactly 5 rows:
  1. Role select: the proposal's roles (at most 5).
  2. Provider select: every provider with at least one resolving profile.
  3. Model select: the selected provider's resolving profiles.
  4. Effort select: `offered_efforts` of the draft profile. When that is empty, a single disabled option "default".
  5. Buttons `Approve` (success), `Reset` (back to the proposal), `Reject` (danger).
- Cascade, each step one interaction update that rewrites the message from the draft:
  - role pick: rows 2-4 show that role's draft;
  - provider pick: draft profile = the provider's `last_profile` if it resolves, else its first profile; effort = that profile's own effort if offered, else the first offered, else `None`;
  - model pick: effort reset the same way;
  - effort pick: set it.
- Limits:
  - At most 25 options per select. Providers and models use pages of 24 plus a `More…` option that moves to the next page and wraps around (`prompt_eval_ui.rs:46-48,490-533` pattern). Page numbers are kept in the draft. Custom ids stay short (`saengharness:models:<id>:<field>`, at most 100 chars).
  - Today's maximums are 9 providers and 10 profiles per provider, so no paging happens in practice; it is a guard.
- Clicks are owner-only, with the same check as `clicks.rs::approve`.
- Approve: validate every draft role (profile resolves; effort in `offered_efforts`, or `None` when empty), then `approval::decide(Once, payload)`. A failure stays on the card and shows the reason; nothing is written.
- Reject: `decide(Reject)`.
- Timeout: the harness writes `Timeout`.
- After any decision the card is edited to the final text with no components. A failed card post writes `Unavailable` (`approval_card.rs:312-366`).
- Boot: `expire_at_boot` also covers this kind.
- Logs:
  - INFO `op=models_card outcome=posted|edited|approved|rejected id= roles= edited=`
  - ERROR `op=models_card outcome=refused|post_failed id= role= profile= effort= error=`

### Lifecycle
Steps 3-5 amended 2026-11-29 by [per-role cards](sub-agent-models-per-role-cards.md): one request per role (`models:<role>`), asked concurrently; per role, owner approve = owner pick, anything else = the proposal.
1. Turn start: the bot sends the profiles env (with provider, tier, efforts) and the parent profile.
2. The harness computes `options()`. With `count <= 1` (bypass) there is no tool, no section, and children run the baseline. Otherwise the tool and the section are added.
3. The orchestrator calls `set_sub_agent_models`. Validation runs, then the request file is written, the stdout event goes out, the bot posts the card, and the harness blocks.
4. The owner edits and clicks Approve. The bot validates and writes the decision with its payload. The harness re-validates, merges into `sub_agents.json` and returns `[APPROVED]` with the active mapping.
5. Reject, timeout, unattended or unavailable: the mapping is unchanged and the result names the active mapping.
6. `agent` spawns resolve each role from the mapping (or bypass/baseline). The progress card head shows the child's profile and effort.
7. Mid-session the tool may be called again with a new card. The proposal is bounded by the ceiling of the orchestrator's current profile and effort; the owner is free.
8. The orchestrator's profile or effort changes (dashboard 🧮/⚡): the ceiling and the bypass are recomputed on the next turn. The stored owner mapping still applies (D7 aside).

### Removal of the 🧩 dashboard pick
- Delete the screen, components, handlers, custom ids and `paint_sub_agent` / `store_sub_agent` / `clear_sub_agent` / `sub_agent_message`, and the `snapshot_sub_agent` call.
- Boot: once, if `sub_agent_message_id` holds an id, delete that Discord message and clear the column. The migration stays.
- `profiles.rs`: delete `sub_agent_pick`, `set_sub_agent*`, `snapshot_sub_agent`, `sub_agent_resolved` and `sub_agent_effort`. `set_default` stops writing `sub_agent_profile`. `sub_agent_profile(catalog, name)` becomes a plain resolve.
- Config:
  - remove `SUB_AGENT_PROFILE` / `SUB_AGENT_EFFORT`, the `Catalog` fields and the two `RUNTIME_PICKS` entries (the array goes to 8);
  - add both names to `legacy::RETIRED` so repair never adds them back; a leftover in an owner `config.toml` is ignored;
  - remove `config.example.toml:203-212`.

## Implementation plan
Work items. Write scopes do not overlap between items that run at the same time. W2 and W3 start after W1 is merged.

W1 common foundation (coder):
- `crates/common/src/config/profiles.rs`: `TIER_KEY`, `Profile.tier` parse, `EFFORT_ORDER`, `effort_rank`.
- `crates/common/src/approval.rs`: `Request.{kind,payload}`, `Decision.payload`, `models:` key prefix.
- `config.example.toml`: the default `tier` values above.
- Tests:
  - `crates/common/tests/config_profiles.rs`: tier parsed, absent, bad value refused.
  - `crates/common/tests/config_repair.rs`: an old example section gains `tier`.
  - approval tests in `crates/common/tests/` (find the file with `grep -l approval crates/common/tests`): old JSON parses; payload round trip; `models:` key accepted.
- Docs: `docs/config.md` (the `tier` key, effort order).

W2 harness (coder, `crates/harness/**`, `docs/harness.md`, `docs/orchestrator.md`):
- New `crates/harness/src/tools/sub_agent_models.rs`: `options()`, proposal validation, owner-payload validation, `sub_agents.json` load/merge/save, tool def and run on `Gate`.
- `crates/harness/src/tools/agents.rs`:
  - `Profile` gains `provider`/`display`/`tier`/`efforts` (serde default);
  - drop `DEFAULT_PROFILE_ENV` and `default_profile*`;
  - `PARENT_PROFILE_ENV`;
  - `resolve_meta` order above, `Meta.effort`, `spawn` effort env, `agent.json` and event `effort`;
  - orchestrator schema without `profile`.
- `crates/harness/src/approval.rs`: a `Gate` entry for kind `sub_agent_models` that returns the decision payload; no grant cache for `models:`.
- `crates/harness/src/tools/mod.rs`: push the tool for the orchestrator only when `count >= 2`.
- `crates/harness/src/roles.rs`: add the tool to `ORCHESTRATOR_TOOLS`.
- The per-turn section, next to `notebook::turn_prompt` in `crates/harness/src/run.rs`; the stored system prompt is unchanged.
- Tests:
  - new `crates/harness/tests/sub_agent_models.rs`, added to `tests/all.rs`, covering:
    - same-provider lock;
    - tier `<=` (equal allowed);
    - an untiered non-parent excluded;
    - an untiered parent leaves only itself;
    - effort `<=`; parent effort `None` gives `[None]`;
    - agy subset rank;
    - bypass count;
    - proposal refusals name the role and the allowed set;
    - an owner payload above the ceiling or cross-provider is accepted, an invalid one refused;
    - merge keeps the other roles;
    - unattended gives `[NO_DECISION]`;
    - the tool is absent on bypass and for non-orchestrator roles;
    - the section is present or absent with it.
  - `crates/harness/tests/tools_agents.rs`:
    - mapping, baseline and bypass resolution;
    - a missing mapped profile falls back with a note;
    - the effort env is set or stripped;
    - the orchestrator schema has no `profile`; `base3` keeps it;
    - remove the default-profile tests.
- Docs: `docs/harness.md#sub-agents`, `docs/orchestrator.md` (new section "Sub-agent models", tool list, prompt section).

W3 bot and removal (coder, `crates/bot/**`, `crates/common/src/config/{profiles,picks,legacy}.rs`, `crates/common/tests/config_{picks,profiles}.rs`, `config.example.toml`, `tests/**`, `docs/{dashboard,config,progress,i18n}.md`, `README.md`):
- `crates/bot/src/backends/harness_turn.rs` `agent_env`: the new profile fields and `SAENGHARNESS_AGENT_PARENT_PROFILE`; no default env.
- `crates/bot/src/harness.rs`: env constants, `resolve_child_profile` effort from meta.
- `crates/bot/src/backends.rs`: `sub_agent_head` reads effort from meta.
- New `crates/bot/src/models_card.rs`.
- `crates/bot/src/approval_card.rs`: route by kind; boot expiry.
- Router and `clicks.rs`: the `saengharness:models:` ids, owner-only.
- Removal: `crates/bot/src/dashboard.rs`, `crates/bot/src/profiles.rs`, common config files, `config.example.toml`.
- The boot stale-🧩 delete.
- `SessionStore::forget_sub_agent_models` (called by `!harnessnew` only) deletes `sub_agents.json`.
- Tests:
  - new `crates/bot/tests/models_card.rs`:
    - 5 rows (4 since the 2026-11-29 per-role amendment), at most 25 options, paging wraps;
    - the provider, model, effort cascade;
    - approve with cross-provider and above-ceiling choices writes `Once` with the payload;
    - an invalid effort is refused with no decision written;
    - a non-owner click is refused;
    - text in th and en.
  - update `dashboard.rs`, `profiles.rs`, `backends.rs` and `live_progress_sub_agents.rs` tests;
  - `config_picks` / `config_profiles` (retired keys ignored, not re-added);
  - one test that the env's `efforts` equals `offered_efforts` for an agy profile (one source);
  - one test that `bot::backend_taxonomy::EFFORTS` keys equal `common::config::profiles::EFFORT_ORDER` (W1 review note);
  - `forget_sub_agent_models` removes `sub_agents.json`, `arm_force_new` keeps it;
  - fix the smokes so they compile.
- Docs:
  - `docs/dashboard.md` (🧩 removed);
  - `docs/config.md` (keys retired);
  - `docs/progress.md`;
  - README Control panel line (drop "sub-agent profile").

Then: a reviewer per item, merge W1, merge W2 and W3, drift review, `merge_main`.

## Verification commands
cargo takes one positional test filter per run, so run each filter as its own command:
- W1: `cargo test -p common --test all <f>` for `f` in `config_profiles`, `config_repair`, `approval`
- W2: `cargo test -p harness --test all <f>` for `f` in `sub_agent_models`, `tools_agents`, `system_prompt`
- W3: `cargo test -p bot --test all <f>` for `f` in `models_card`, `dashboard`, `profiles`, `backends`, `live_progress_sub_agents`, `session_transcript`, `approval_card`; then `cargo test -p common --test all <f>` for `f` in `config_picks`, `config_profiles`
- Every item: `cargo clippy -p <pkg> --all-targets`, `cargo fmt --check`.
- End of milestone (owner approval needed): `cargo xtask test --all`. Optional and manual: a Discord smoke through the test channel. What it cannot drive (a real client click on a select) stays unverified.

## Risks
- The opencode_go and chatgpt default tiers are guesses; the owner should confirm them.
- A blocked tool holds the turn for up to `approval_timeout_s`. The heartbeats keep the watchdog quiet (existing path).
- Payload JSON on disk is owner-controlled: the harness re-validates it before any use.
- Removing `SAENGHARNESS_AGENT_DEFAULT_PROFILE` changes base3 threads that relied on the 🧩 pick: they now inherit the parent unless the call names a `profile`.

## As built (drift review 2026-11-28)
The drift review passed: no blocker or major drift. The code differs from the design in these places:
- A1 Approval: the harness also accepts a `session` decision as an approval, and never caches it (`crates/harness/src/tools/sub_agent_models.rs`). The card writes only `once`.
- A2 An orchestrator `agent` call that still sends `profile` gets WARN `op=agent outcome=profile_arg_ignored` and a `Note:` line; the mapping decides (`crates/harness/src/tools/agents.rs` `resolve_meta`).
- A3 A mapped role whose profile is gone is left out of the card's `active`, the tool result and the prompt section (one filter, `active()`). It stays on disk.
- A4 The per-turn section is wrapped in `<system>...</system>`, like the Notebook digest.
- A5 A card role line always shows `proposed` or `edited`. When `active` holds that role at another choice, `; current: <profile>/<effort>` follows. `by` is ignored.
- A6 `arm_force_new` deletes the mapping from every caller, not only `!harnessnew`: the degenerate-reply recovery (`crates/bot/src/backends/harness_turn.rs`) and the learning teacher (`crates/bot/src/learning.rs`, its own channel) too. So a bot-armed degenerate reset dropped an owner-approved mapping. FIXED (SM.6): the delete moved to `SessionStore::forget_sub_agent_models`, called only by `!harnessnew`.
- A7 Logs: `op=models_card outcome=posted` is logged before the Discord send. A failed send logs the generic approval error, not `outcome=post_failed`. Open: TODO SM.7.
- A8 A models card expired at boot gets the generic `expired` text, not the models final text (`crates/bot/src/approval_card.rs` boot expiry). Open: TODO SM.7.
- A9 `Draft` also stores the config path, so a click can rebuild the card.
- A10 The tool schema has no `effort` property when no candidate has an effort, and sets top-level `additionalProperties: false`.
- A11 `tests/smoke_chatgpt.rs` still calls `env_remove("SAENGHARNESS_AGENT_DEFAULT_PROFILE")`. It is dead code and harmless. Open: TODO SM.7.
- A12 `options()` logs WARN `no_parent` every time it builds a ceiling without a parent profile (tool list, turn prompt, spawn). Open: TODO SM.7.
- A13 `send_message` from an orchestrator re-resolves the child's profile/model/effort with the `agent` rules (`agents::remap_meta`, via `resolve_meta`): a changed result rewrites `agent.json` (description, agent, cwd, read_only, parent_tree kept), logs INFO `op=send_message outcome=mapping_applied` and prefixes the result with `Note: <name> now runs <profile>/<effort> (was ...) per the sub-agent mapping.` (blank profile shows as `baseline`). A failed write logs ERROR `outcome=meta_write_failed` and runs the stored meta. Test `tools_agents::send_message_reapplies_the_current_mapping_to_a_stored_child`.
