# Orchestrator merge card: no timeout, the bot merges on the click

Status: built 2026-11-29 (W1 harness, W2 bot, W3 drift fixes; drift re-review pass), owner request 2026-11-29 (gate answer B). Amends [orchestrator-merge-main](orchestrator-merge-main.md) Step 2 `ask` and [anvil-soft-block-and-approval](anvil-soft-block-and-approval.md) "First consumers 2" (`tool:merge_main`).

## Evidence (traced 2026-11-29, `82f5fea`)
- `harness/tools/merge.rs` `merge_main_card`: mode `ask` + `tool:merge_main` listed (shipped default `[anvil] approval_tools`) + attended turn = in-turn `Gate::ask`, `approval_timeout_s` 300 (max 3600); timeout = `[NO_DECISION]`, main untouched. The turn holds the thread while it waits (update drain stays busy).
- Otherwise `gate_line`: writes `orchestrator/merge_request.json {branch, head}` and tells the LLM to end its reply with a `SAENGHARNESS_GATE` line (kind `orchestrator_merge`). The gate row is durable (bot.db `gates`, no timeout, 24 h reminder), but it depends on the LLM writing the marker exactly, and after the click the resumed LLM must call `merge_main` again.
- `phase::answer_merge_gate` stores `<branch>@<head>` in bot memory; `merge_main` merges only when it equals the head after its own catch-up (`prepare` step 1). Main moving while the card waits changes that head = "stale", asks again.

## Goals
- G1 `ask` mode never waits inside a turn: `merge_main` records the request and the turn ends; the thread is free (no job, update can swap).
- G2 The bot posts the merge card itself from the request file (no LLM marker needed). The card has no timeout and survives a bot restart (gate row); the owner clicks whenever.
- G3 `merge` click: the bot starts the resumed turn; the harness runs the whole merge (catch-up, merge, push, cleanup) before the first LLM step, with no new tool call by the LLM.
- G4 The LLM's first message of that turn states the approval (who, when, waited) and every step's result (or the failure / stale text), then it does the handover.
- G5 `keep branch` click: no merge; the resumed turn says so; the LLM hands over naming the branch.

## Non-Goals
- `auto` and `never` modes: unchanged. Other ask-tier keys (`bundle:browser`, `bundle:roblox`) keep their in-turn 300 s card.
- No new config key.
- Approval stays in bot memory (never a session file, D-MM.4); a bot restart between the click and the resumed turn loses it, so the LLM is told to call `merge_main` again (a new card).

## Design
### Contract (shared by W1 and W2)
- `orchestrator/merge_request.json` = `{branch, head, asked_at}`: `head` = the integration branch HEAD after `prepare`'s catch-up (as today), `asked_at` unix ms. Written by the harness only.
- Approval env `SAENGHARNESS_ORCH_MERGE_APPROVED` = `<branch>@<head>` (unchanged). The harness compares it with the branch HEAD read BEFORE its own catch-up (today: after, so a main that moved while the card waited reads stale).
- `orchestrator/merge_declined.json` = `{branch, head, at}`, written by the bot on `keep branch`; the bot deletes `merge_request.json` then.
- Pending merge = `merge_request.json` exists. The bot clears its in-memory approval at turn end once no request file remains.

### Harness (W1)
- `merge.rs` ask path: write the request (with `asked_at`), INFO `orchestrator: merge_main asks`, result: `merge_main: <branch> is ready (<head 8>); the bot posts the owner's merge card after this turn. End your turn now with a short status: no SAENGHARNESS_GATE line, no notebook handover. When the owner clicks merge, your next turn starts with the merge result.` No `SAENGHARNESS_GATE` text.
- Drop the in-turn card path: `merge_main_card` / `MERGE_MAIN_KEY` go; `approval::parse_keys` drops `tool:merge_main` with WARN `approval: tool:merge_main is never asked in-turn; the merge card is used` (old configs keep working).
- Turn start (`run.rs`, orchestrator role only, before the prompt is pushed): `merge::approved_merge(ctx)`; when the env approval is set and a request exists:
  - env `<branch>@<head>` == request `branch@head` and the integration branch HEAD (before any git write) == `head` (nobody committed since the ask): run `prepare` (catch-up again; main may have moved, that is fine) then `land`. Result block (prepended like the Notebook digest, `<system>...</system>`): `[merge_main ran on the owner's approval] approved by owner, asked <asked_at>, waited <s>s, branch <b>, approved head <head>` + the `land` JSON (merged / pushed / cleanup / main_head) or the failure / catch-up conflict text. `merge_request.json` is deleted after any outcome. INFO `orchestrator: merge_main on approval` (branch, tip, outcome).
  - mismatch (a commit on the branch since the ask, other branch): no git write; block `[merge_main not run] the approval was for <branch>@<head>, the branch is now at <x>: call merge_main again (a new card)`; request deleted; WARN `orchestrator: merge approval stale`.
  - env set, no request: block-less, WARN `orchestrator: merge approval without a request`.
- `notebook handover` refused while a merge is pending: `[BLOCKED] handover: the owner has not answered the merge card yet; end your turn [guard: merge]`. After `keep branch` (no request, `merge_declined.json`) the handover reads `main = owner` as today.
- Tool description (`MergeMain`), `assets/roles/orchestrator.md`, `assets/skills/role-orchestrator/SKILL.md` Merge-and-handover step 4: `ask` = the bot posts the card after your turn; end the turn; your next turn starts with the result; then handover.

### Bot (W2)
- `jobs.rs` turn end of an orchestrated job, where reply markers are applied (`let (mut result, gate_key, opened)` ~L2154): no gate opened by the reply + `orchestrator/merge_request.json` present + no open `orchestrator_merge` gate for the channel = `phase::open_merge_gate` (`gates.open` kind `orchestrator_merge`, question `merge <branch> (<head 8>) into main?`, options `merge` / `keep branch`, resume_when `merge runs the merge before your next step; keep branch hands it to the owner`) used as `opened`, so the normal gate card post and the goal-loop pause handle it. INFO `orchestrator.merge_gate: card opened` (branch, head, gate). A gate line the LLM still writes opens its gate first; the bot does not open a second.
- `answer_merge_gate`: `merge` stores `<branch>@<head>` from the request (unchanged); `keep branch` writes `merge_declined.json`, deletes `merge_request.json`, stores nothing. Both then resume the thread as gates do today (`Pressed::Turn` / typed reply).
- `phase::on_turn_end`: no `merge_request.json` left = `set_merge_approval(dir, None)`.
- Goal loop: the bot-opened gate pauses the loop like a reply gate.
- `config.example.toml` `[anvil] approval_tools` default drops `tool:merge_main`; `docs/config.md` says `merge_main = ask` uses the gate card with no timeout.

## Implementation plan
- W1 harness: `crates/harness/src/tools/merge.rs`, `crates/harness/src/run.rs`, `crates/harness/src/tools/notebook.rs`, `crates/harness/src/approval.rs`, `crates/harness/tests/merge.rs`, `crates/harness/tests/notebook.rs`, `crates/harness/tests/approval.rs`, `assets/roles/orchestrator.md`, `assets/skills/role-orchestrator/SKILL.md`, `docs/harness.md`, `docs/orchestrator.md`. Tests first (red): (a) ask writes `{branch, head, tip, asked_at}`, result has no `SAENGHARNESS_GATE`, no `approvals/` request even with `tool:merge_main` listed + attended; (b) turn start with a matching approval merges and the first user message holds the approval + land result; (c) main moved after the ask: still merges (today: stale); (d) a commit on the branch after the ask: stale block, no merge, request deleted; (e) handover refused while pending, allowed after `merge_declined.json`; (f) `tool:merge_main` in the key list is dropped with WARN.
- W2 bot: `crates/bot/src/orchestrator/phase.rs`, `crates/bot/src/harness.rs`, `crates/bot/src/jobs.rs` (open the merge gate as `opened`), `crates/bot/tests/orchestrator_phase.rs`, `config.example.toml`, `docs/config.md`, `docs/gate.md`. Tests first (red): (a) turn end with a request opens one `orchestrator_merge` gate, a second turn end opens none, a reply gate line opens no second; (b) `merge` answer stores `<branch>@<head>`, `keep branch` writes `merge_declined.json` and deletes the request; (c) turn end with no request clears the approval; (d) the gate is still open after reopening the store (restart).
- Orchestrator: this doc, the amended lines in the two parent designs, `TODO.md`.

## As built (drift review 2026-11-29)
- A1 `keep branch` (G5): the bot writes `merge_declined.json`; the next orchestrator turn start shows `<system>[merge_main declined] ...</system>` once (`merge::declined_block`, file deleted after; declined wins over an env approval). `MERGE_FILES` lists it (bot archive list agrees).
- A2 G4: the harness prepends the block; the role row and `role-orchestrator` step 4 tell the LLM to restate it first (approver, time, waited, each step), then hand over.
- A3 `approved_merge` runs `prepare(ctx, "auto")`: a `merge_main = never` set between the ask and the click does not stop an approved merge (the click is the authorization).
- A4 No `tip` field: the request is `{branch, head, asked_at}` as the Contract says (test (a) below predates it).
- A5 A typed owner reply that does not start with `merge` resolves the card as decline (existing prefix rule).
- Not covered by a test: the `Jobs.run_job` wiring that opens the card (only the `phase` functions are unit-tested); live Discord click not run.

## Verification
- `"$USERPROFILE/.cargo/bin/cargo.exe" test -p harness --test all merge::`
- `"$USERPROFILE/.cargo/bin/cargo.exe" test -p harness --test all notebook::`
- `"$USERPROFILE/.cargo/bin/cargo.exe" test -p harness --test all approval::`
- `"$USERPROFILE/.cargo/bin/cargo.exe" test -p bot --test all orchestrator_phase::`
- Manual (owner): an orchestrator task to `merge_main` in `ask`; the turn ends; the card stays past 5 min; click `merge`; the next turn shows the merge result and hands over.
