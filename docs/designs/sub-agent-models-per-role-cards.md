# Sub-agent models: one card per role (Anvil orchestrator)

Status: built 2026-11-29 (W1 harness, W2 bot; drift review pass), owner request 2026-11-29. Amends [sub-agent-model-selection](sub-agent-model-selection.md) G6, D2, the Discord card section and Lifecycle steps 3-5.

## Goals
- G1 `set_sub_agent_models` posts one Discord card per proposed role, all at once (3 roles = 3 cards).
- G2 Each card has the role's provider / model / effort selects plus `Approve` and `Reset`. No `Reject` button.
- G3 The tool returns only after every card is decided: the owner approves each card, or the timeout hits.
- G4 Timeout: a card with no click within `[anvil] approval_timeout_s` (default 300 = 5 min) applies the orchestrator's proposal for that role. Roles the owner approved keep the owner's pick.

## Non-Goals
- No change to the ceiling, bypass, `validate_proposal`, the `sub_agents.json` format, spawn / `send_message` resolution, or the prompt option list.
- No new config key: the 5 minutes is the existing `approval_timeout_s` default (D9 kept).
- Non-orchestrator threads: unchanged (no tool, no card).

## Decisions
- P1 Per role, owner `once|session` with a valid payload = the owner's pick (`by: owner` when edited, else `proposal`). Every other outcome of that role's card = the proposal (`by: proposal`): `timeout`, `unavailable` (card post failed, boot expiry), `reject` (a card posted by the old build), an invalid owner payload (ERROR logged).
- P2 Unattended (`SAENGHARNESS_APPROVAL_MODE` not `attended`, incl. `bypass_approval_wait`): superseded 2026-12-03 (W2): cards post anyway, the owner is pinged once per round (`payload.round`), an unanswered card times out into the proposal (ceiling-bounded, so it never exceeds the orchestrator's own model/effort); result `<roles> auto-approved after timeout`. Only the no-gate case (P3) skips cards.
- P3 No approval gate for the turn: the proposal applies, ERROR `outcome=unavailable` logged. Only a failed `sub_agents.json` write keeps the previous mapping (`[NO_DECISION] unavailable`).
- P4 Request key per card = `models:<role>` (still the `models:` prefix, never cached). Request payload unchanged in shape: `proposal`/`active` hold the one role.

## Design
### Harness (`crates/harness/src/tools/sub_agent_models.rs`)
- After `validate_proposal`, one `Gate::ask_models` per role with key `models:<role>`, args preview `role: profile/effort`, the shared `reason`, payload `{proposal: {role}, active: {role if any}, parent}`.
- The asks run concurrently (`futures_util::future::join_all`); each has its own `wait` and timeout, so all cards are live together and the tool returns when the last is decided.
- Per role outcome per P1; one `merge` of all roles at the end; INFO `op=sub_agent_models outcome=approved roles= edited= proposal_applied=[role: cause]`.
- Result heads: all owner-approved = `[APPROVED] sub-agent models` (+ ` (owner edited: a, b)`); any role on the proposal by timeout etc. = `[APPROVED] sub-agent models (owner edited: a; proposal applied: b timeout, c unavailable)`; a timed-out role is named `<roles> auto-approved after timeout` (W2: unattended turns post cards too, no `unattended` head). `[REJECTED]` is gone. Then ` - active: {...}` as today.
- Tool description and the per-turn `## Sub-agent models` section say: one card per role; the call waits until every card is approved or times out; an unanswered role runs your proposal.
- `crates/harness/src/approval.rs`: no change expected (`ask_models` is per request already).

### Bot (`crates/bot/src/models_card.rs`)
- A card holds one role (the request's proposal). Rows: provider, model, effort, buttons `Approve` / `Reset`. The role select row and `Action::Reject` / `reject()` are removed. A click on an old card's `reject` or `role` custom id parses to `None` and is ignored.
- Card text: `🧩 **ขออนุมัติ model ของ sub-agent: <role>**` / `Sub-agent model to approve: <role>`, then the role line, reason, deadline and `ไม่กด = ใช้ค่าที่ orchestrator เสนอ` / `no click = the orchestrator's proposal runs`.
- Final text: approved = as today; `timeout` and `unavailable` = `⌛ หมดเวลา: ใช้ค่าที่ orchestrator เสนอ` / `⌛ timed out: the proposal runs` plus the proposal line.
- Logs: drop `outcome=rejected`; the rest unchanged.

## Implementation plan
- W1 harness: `crates/harness/src/tools/sub_agent_models.rs`, `crates/harness/tests/sub_agent_models.rs`, `docs/orchestrator.md` (card round trip, result heads, unattended), `docs/harness.md` (key prefix line). Tests first: (a) 2 roles post 2 requests with keys `models:<role>`; (b) one approved with an edit + one timeout = owner pick + proposal, head names both; (c) unattended = cards still post, timeout applies the proposal (W2 replaced "no request file"); (d) a `reject` decision = proposal.
- W2 bot: `crates/bot/src/models_card.rs`, `crates/bot/tests/models_card.rs`, `docs/dashboard.md` if it names the buttons. Tests first: (a) a one-role card has 4 rows and no reject/role custom id; (b) timeout final text shows the proposal line; (c) a `reject` click id is not parsed.
- Orchestrator: this doc, the parent design's amended lines, `TODO.md` items.

## As built (drift review 2026-11-29, nits)
- A1 `models_card::card_proposal`: a payload with several proposal roles (old harness) shows the first role in sorted order; WARN `models card: proposal holds several roles` names the ignored ones.
- A2 A `reject` decision (old card) renders the timeout text plus the proposal line, consistent with P1.
- A3 (superseded by W2) the unattended INFO log value `proposal_applied=["unattended"]` is gone: unattended runs the same card path, so the log lists `role: cause` per role.
- W2 round markers: `models_card::first_of_round` writes `round-<id>.ping` per round; each new marker first prunes `round-*.ping` older than 24 h (`prune_round_markers`).

## Verification
- `"$USERPROFILE/.cargo/bin/cargo.exe" test -p harness --test all sub_agent_models::`
- `"$USERPROFILE/.cargo/bin/cargo.exe" test -p bot --test all models_card::`
- `"$USERPROFILE/.cargo/bin/cargo.exe" test -p bot --test all approval_card::`
