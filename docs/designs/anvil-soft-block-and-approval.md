# Design: Anvil soft-block guardrails and in-call owner approval card

Owner request 2026-11-28 (attachment `message.txt`). Two parts: (1) a guard refusal blocks the call
and the turn goes on, (2) a restricted tool call waits on a 3-button owner card (approve once,
approve for session, reject). Owner pages after the change: [orchestrator](../orchestrator.md)
(§Pre-call file guard, §Shell guard and restore, §Kill-switch), [harness](../harness.md) (new
§tool approval). Status: implemented 2026-11-28.

## As built (differs from the plan below)
- Approval events are `events::ApprovalEvent` (not `Event`), one JSON line on process stdout via
  `approval::stdout_sink` (not `--events-file`).
- `bundle:roblox` approval adds its tools only from the next turn (`tools::bundle_tools` adds none
  mid-turn; its host tools need the bot's Roblox env at turn start); `bundle:browser` adds
  `browser` + `browser_setup` from the next step.
- `request_tool` is offered to base3 only in practice: top level only, and no role row lists it
  (no role row gets bundles). The requestable bundles are named in its description, not in the
  system prompt.
- Scope strings: `approved_once` on a bundle = `this turn only` (`bundle:roblox`: `none: this
  bundle's tools cannot be added mid-turn`); `approved_session` on a tool key = `this task` (bundle:
  `this thread until !clear or !tool off`, roblox: `this thread from the next turn`; tool once:
  `this call only`).
- `LlmRunner::new` defaults `soft_block` off; only `LlmRunner::from_env` (`src/main.rs:303`, used by
  children too) reads `SAENGHARNESS_POLICY_SOFT` and turns it on.
- sha256 of the fingerprint via the `sha2` crate (`policy_guard::sha256_hex`).
- A session grant that cannot be saved decides `once` instead, and the card says so.
- Card message refs live in `<session>/approvals/<id>.card.json`; a harness decision
  (`approval_decision` with `by` != `owner`) closes the card.
- Boot expiry skips threads with a pending-job marker (their harness may still run).
- Extra Hard cause `turn_end_repeat` (second turn-end catch) and `soft_block_off` (switch off).
- Amended 2026-11-29 ([child strike limit as config](child-strikes-config.md)): a child's
  `strike_limit` = `[orchestrator] child_strikes` (default 5, env `SAENGHARNESS_POLICY_CHILD_STRIKES`),
  was `CHILD_STRIKES` 2; event `policy_violation` carries `of`; the live card shows one line per block.
- No `tools::approval_tier` / `Tier` type (drift review D3, 2026-11-28). The tiers are a concept,
  realized by: `Allow` = a tool in the agent's list with no listed key; `Ask(key)` =
  `approval::call_key` (a listed `tool:<name>`, asked in `run.rs` dispatch) plus `request_tool`
  (`bundle:<name>`) and `merge_main` (`tool:merge_main`), which ask from inside their own call;
  `Hidden` = the role row (`RoleSpec::offers`) and unlisted bundles, never askable.
- An open-ended tool is never an ask-tier key: the harness drops such a listed key with a WARN
  `approval: open-ended tool key dropped` and `call_key` refuses it (drift review D2).
  `approval::OPEN_ENDED_TOOLS` (run_terminal_command, write_file, str_replace, agent, send_message,
  browser, computer_use, gemini-subagent__gemini_subagent) plus `approval::open_ended`: an MCP name
  whose part after `__` is `call`, ends `_call` or starts `execute` (`roblox__call`,
  `craft__craft_call`, `roblox__execute_luau`); `rust__find` stays askable.
- An approved-once request for a bundle whose tools cannot be added mid-turn (`bundle:roblox`)
  says no tools arrive this turn and the grant does not carry over; a repeat in the same turn
  answers from `TurnState.once_no_tools` (`by: cache`, no new card). Approved-for-session on it:
  scope `this thread from the next turn`.
- Non-owner click log: WARN `approval: click refused` with `reason="not the owner"` (the design
  text below said `approval: click by non-owner`; drift review D7).
- Docs as built: [orchestrator](../orchestrator.md#pre-call-file-guard-harnesspolicy_guard-runrs-dispatch),
  [kill-switch](../orchestrator.md#kill-switch), [tool approval](../harness.md#tool-approval).

## Evidence (traced 2026-11-28 on `2b7d16f`)
The owner's premise ("Anvil kills the process") is partly right:
- One harness process runs one turn. A layer 2-5 refusal sets `stopped` (`crates/harness/src/run.rs:1159`).
  Every later call in the same response gets `policy_guard::NOT_RUN` (`run.rs:1084-1097`,
  `policy_guard.rs:19`). The loop ends with `break Output::PolicyViolation` (`run.rs:1245-1250`),
  and the CLI exits 5 (`cli.rs:337-341`). So the process ends normally; no signal kill.
- Real kill: for the orchestrator only, `stop_background` kills every background task, running
  sub-agents included (`run.rs:1148-1157`).
- Strikes 1..N-1 already resume, but as a new turn: the bot parses the event
  (`bot/src/backends/harness_turn.rs:983-1001`, `orchestrator.rs:140`). `Jobs::handle_violation`
  (`bot/src/jobs.rs:1266`) then queues `TurnKind::PolicyResume`. Strike N or quarantine opens
  the `orchestrator_strike` gate card.
- Strike count = the line count of `<session>/orchestrator/violations.jsonl`, reset on an owner
  turn (`orchestrator.rs:338-369`). Limit `[orchestrator] strikes_before_owner` = 3.
- A child's turn stops the same way. Its caller reads `status: policy_violation`
  (`harness/src/tools/background.rs:199-219`). The child's background tasks are not killed.
- Soft refusals already exist and give no strike: read deny `[BLOCKED]`, brief guard, language
  guard, merge refusals (`files.rs:25`, `tools/agents.rs:320,539`, `tools/merge.rs:45`).
- Loop detection today: `write_todos` repeat (recover at 3, stop at 6;
  `tools/session_tools.rs:29-30`, `run.rs:1256-1273`) and `MAX_AGENT_STEPS` 2000 (`run.rs:31`).
  No same-tool/same-args detector, no config key for either.
- No mid-call owner channel. stdin is read once (`cli.rs:29,127`). `ask_user` writes
  `pending_ask.json` and tells the model to end its turn (`session_tools.rs:49`); the answer
  comes as the next turn (`bot/src/gate.rs:530` `from_ask_events`).
- Restricted visibility already exists. A role sees only its row
  (`tools/mod.rs:214-216` `retain(spec.offers)`). `!tool on` bundles (`browser`, `roblox`) reach
  the main agent as `SAENGHARNESS_UNLOCKED_TOOLS` (`tools/mod.rs:99-126`, `bot/src/session.rs:472-483`).
- Pending-then-owner-card pattern: the wakeup tool returns at once with state `WAKE_ASKED`. The bot
  posts a confirm card after the turn, and a click arms it (`bot/src/wakeup.rs:31,175`,
  `jobs.rs:1210-1251`).
- Live tails the bot already has: the main turn's stdout file (`bot/src/live_progress/state.rs:772`
  `StreamReader`) and each child's `agents/<name>/events.jsonl` (`live_progress/sub_agents.rs:2`).
- Shell commands run with `SAENGHARNESS_*`/`ANVIL_*`/`HARNESS_*` scrubbed from their env
  (`tools/terminal.rs:666-667`).

So what a refusal costs today:
- the rest of the response, dropped;
- a whole new turn (the full prompt is sent again, warm only within the provider's cache TTL);
- the orchestrator's running children, killed (their work is lost; sessions survive);
- one ⛔ notice per strike.

## Goals
- G1 A layer 2-5 refusal below the strike limit returns structured feedback to the model, and the
  turn goes on in the same process. Background tasks and children keep running.
- G2 Loop safety needs no new timer. The circuit opens (hard stop, today's exit-5 path plus the
  owner gate) on any of:
  - the strike limit;
  - evasion: a layer 4/5 catch of a target already refused this turn;
  - quarantine.
- G3 A restricted tool call can wait in-process on an owner card with 3 buttons. The model gets
  one of 5 machine-readable outcomes, and each outcome says whether to retry.
- G4 Approval never overrides a hard guard: a `Deny` in the role × class matrix, or R7, stays
  refused. A role row is never widened by a click.
- G5 One source per fact: a session grant of a `!tool` bundle is `tools.txt`, so the `!tool`
  card, the dashboard and the harness agree.

## Non-Goals
- No OS sandbox (unchanged, [Non-goals](../orchestrator.md#non-goals)). A same-user process can
  forge any file the harness reads; see Risks.
- No LLM or risk-score auto-approver (it can be injected, and it adds latency and tokens).
- No approval card raised by a sub-agent (children ask their caller; see D-A3).
- No time-based cooldown (see Part 1 §Why no time cooldown).
- No change to the strike count source, the reset rule or the gate transport.

## Part 1 — Soft block

### Flow (harness `run.rs` `dispatch` + `policy_guard`)
1. A call passes provisioning, then hits layer 2 (pre-call), layer 3 (R7) or layer 4/5 (after
   the call, restore done). Same detection as today.
2. `policy_guard::record` appends the violation line (strike n) and emits the `policy_violation`
   event, with three new fields: `soft: bool`, `fingerprint`, `repeat`.
3. `policy_guard::ladder(&TurnLedger, refusal, strike, of) -> Step`:
   - `Soft`: n < N, not quarantined, not evasion.
   - `Hard(cause)`: n >= N (`strike_limit`), restore failed (`quarantine`), or a layer 4/5
     refusal whose fingerprint was refused earlier in this turn (`evasion`: the model got around
     layer 3 on a target it was already told is refused).
4. `Soft`:
   - The tool result is the `guard_blocked` payload (Schemas §1).
   - The rest of this response's calls get `skipped` (Schemas §1b), as today's `NOT_RUN`. The
     batch was planned on the refused call, so it re-plans.
   - The loop goes on to the next LLM step.
   - No `stop_background`.
   - WARN `guard: soft block {op, role, agent, guard, layer, class, paths, strike, of, fingerprint, repeat, next: continue}`.
5. `Hard`: today's path. `stopped`, `NOT_RUN`, `stop_background` (orchestrator), warning note,
   `Output::PolicyViolation`, exit 5. The last tool result is the `circuit_open` payload.
   ERROR `guard: circuit open {cause, strike, of, fingerprint, next: exit}`.
6. Turn-end layer 4 (`shell_guard::turn_end`, `run.rs:1276-1311`) below the limit:
   - push the warning as a `<system>` note and run one more LLM step, so the model learns of it;
   - a second turn-end catch in the same turn is `Hard`.
7. Child: steps 1-6 run inside the child's process. At `Hard`, the caller reads
   `status: policy_violation` as today. Its report attestation lists the soft blocks
   (`Attestation.violations`), so the reviewer and the orchestrator see them.

`TurnLedger` (per process, in memory) holds `refused: HashMap<fingerprint, count>` and
`turn_end_catches`. Fingerprint = first 12 hex of `sha256(role|class|sorted normalized target paths)`. The guard id is
not part of a path key, so a file-tool refusal and a shell write of the same path match (that is
what makes a layer 4 catch of it `evasion`). A refusal with no paths (push to main, ref move) uses
`role|guard|<R7 what text>`. Command text is never part of the key, so `> x`, `tee x` and
`python -c open('x')` on one path count as one target.

### Bot side (`jobs.rs` `handle_violation`, `orchestrator.rs`)
- `Violation::from_stdout` collects every event of the turn, not just the first.
- Resume rule: queue `PolicyResume` only when `output.type == policy_violation` (a hard stop).
  A turn that ended normally with soft blocks gets no resume.
- Notice: one ⛔ notice per turn, `t!`. It lists the count, paths, classes and the last strike
  `n/N`, plus "recovered in the turn" when soft. Today it is one notice per strike.
- Gate at N and quarantine: unchanged.

### Why no time cooldown
- A model does not wait: a sleep just burns wall time and keeps the bot's watchdog clock
  running (`docs/architecture.md:200`).
- What stops a loop is counting. Three things count:
  - the fingerprint repeat in the payload;
  - the per-thread strike file, which persists across bot-driven turns (`PolicyResume`, goal
    loop) until an owner message;
  - `MAX_AGENT_STEPS` as the backstop.

### Risks kept alive by a live process, and the guard for each
- Persistent prompt injection. The injected text stays in context and the model keeps trying.
  - Guards: strike limit per thread; evasion makes it hard at once.
  - The payload never echoes the command or the injected text. It names only the target path,
    class, rule and the sanctioned alternative.
- Classifier probing (trying shell variants until layer 3 misses one).
  - Guards: the fingerprint is by target, not by text; a layer 4/5 catch of a refused target is
    `evasion`.
  - The payload names no detection mechanism. `guard` is the coarse id, never "R7 lexer".
- Hallucinated retry loops.
  - Guards: `repeat` and `retry: never_same_target` in the payload.
  - A refusal whose next one would hit the strike limit carries `warning: one more refusal this
    turn ends the turn` (as built: `strike + 1 >= of`, any target; drift review D5). The strike
    limit is the ceiling.
- Side effects outside the tree (network, files outside the snapshots). Not restored today, not
  restored after either: the ceiling is unchanged. Soft blocking does not widen it, because
  detection and restore run before the model's next step.
- Half-restored state. A failed restore is `quarantine`, which always means `Hard`.

## Part 2 — Owner approval card

### Tiers (concept; as built: `approval::call_key` + `request_tool` + `merge_main`, see As built)
- `Allow`: in the row, runs.
- `Ask(key)`: in the row, but each call needs a grant; `key` is the grant unit.
- `Hidden`: not in the schema. A role's row and the matrix stay as today: `Hidden` and `Deny`
  are never askable (G4).
- `key` = what a grant covers, never a whole open-ended tool:
  - `bundle:browser`, `bundle:roblox`;
  - `tool:merge_main`;
  - later `shell:<rule>` (Phase C).
  - "Approve for session" on `run_terminal_command` as a whole is not offered.

### First consumers (D-A1, owner may change)
(amended 2026-11-29: `merge_main` no longer asks in-turn; `tool:merge_main` is dropped from the key list with WARN; [merge card with no timeout](orchestrator-merge-card-no-timeout.md).)
1. `request_tool {name, reason}` for the `!tool` bundles, on the top-level agent of a thread
   whose row allows them (the base3 main agent when `[orchestrator] enabled = false`). Today
   the owner must type `!tool on` first.
   - The system prompt gets one catalog line: `Ask-tier tools (call request_tool): browser, roblox`.
     The bundle schemas stay out until a grant.
   - On approval, the harness adds the bundle's tools to `self.tools` for the rest of the turn.
     This breaks the prompt-cache prefix once.
2. `merge_main` with `[orchestrator] merge_main = "ask"`. Today it returns a `SAENGHARNESS_GATE` line,
   and the owner's answer costs one resume turn
   ([orchestrator-merge-main](orchestrator-merge-main.md)).
   - With the card, the call waits and merges on "approve once".
   - "Approve for session" = `auto` for the rest of this task (cleared at handover).

### Lifecycle (harness `crates/harness/src/approval.rs`, new)
The file protocol is shared by harness and bot, so it has one home: `crates/common/src/approval.rs`
(request/decision types, paths, atomic write, `create_new` decide, id check, env names). The harness
side (tiers, wait loop, payloads) and the bot side (card, click) both call it. Split during the
implementation, 2026-11-28: plan step 4 = P4 `common::approval`, then P4H the harness hook.
1. `dispatch`: the policy guards run first. A refused call never becomes a card. Then the tier
   is checked.
2. `Ask(key)` path, in order:
   - **Session grant**: the key is in the turn's grants (env `SAENGHARNESS_TOOL_GRANTS` at turn
     start, plus grants given in this turn). Run the tool; the result gets no header.
   - **Refused earlier this turn**: the key was rejected or timed out in this turn. Return the
     cached outcome (`by: cache`). No new card.
   - **Unattended turn**: `SAENGHARNESS_APPROVAL_MODE=unattended` (bot turn kinds `GoalLoop`,
     `PolicyResume`, `Bot`). Return `approval_timeout` with `cause: unattended`, `waited_s: 0`.
   - **Otherwise**: the request path, steps 3-6.
3. Request:
   - id = 32 hex from `getrandom` (already a harness dependency).
   - Write `<session>/approvals/<id>.request.json` atomically (temp + rename):
     `{id, key, tool, args_preview (common::redact, 300 chars), reason, role, agent, created, timeout_s}`.
   - Emit event `approval_request{id, key, tool, timeout_s}` on stdout. The bot reads the card
     text from the request file (`common::approval::read_request`), the one source.
   - INFO `approval: request {id, key, tool, role, timeout_s}`.
4. Wait:
   - Poll for `<id>.decision.json` every 1 s.
   - Emit `approval_wait{id, waited_s}` every 30 s. It is progress for the bot's stall watchdog,
     which reads the stdout file's mtime.
   - Background tasks and children keep running.
   - The rest of the response's calls wait in order. Dispatch is already sequential
     (`run.rs:1084`), so this is the queue: at most one pending card per process.
5. Timeout (`SAENGHARNESS_APPROVAL_TIMEOUT_S`, default 300): the harness does a `create_new` of the
   decision file with `{decision: "timeout", by: "harness"}`.
   - `create_new` is the compare-and-swap: the first writer wins.
   - If the file already exists, the owner won the race, and the harness reads and applies the
     owner's decision.
   - The 300 s default stays within a 5-minute prompt-cache TTL, so the next request after the
     wait is still cached.
6. Decision:
   - `once`: run the tool. Result = `approved_once` header + the tool output.
   - `session`: add the key to the turn's grants, run the tool. Result = `approved_session`
     header + the tool output.
   - `reject`: no run. Result = `rejected`; the key goes into the refused-this-turn cache.
   - `timeout`, or `unavailable` (the card could not be posted): no run. Result =
     `approval_timeout`; the key goes into the refused-this-turn cache.
   - INFO `approval: decision {id, key, decision, by, waited_ms}`.
   - A decision file that does not parse: ERROR
     `approval: decision unreadable {id, path, error, next: treat as reject}`.

### Bot side (`crates/bot/src/approval_card.rs`, new)
- Watch: `harness_turn` tails the main turn's stdout file for `approval_request`, whether or not
  live progress is on (the same `StreamReader`). Children never raise one (D-A3).
- Card (`t!`, never ephemeral):
  - Content: role and agent, tool, key, the args preview, the model's reason and the deadline
    clock.
  - Buttons `saengharness:approve:<id>:once|session|reject`, labels `Approve once` /
    `Approve for session` / `Reject`.
  - Post failure: `create_new` the decision `{decision: "unavailable"}`. ERROR
    `approval: card post failed {id, channel, error, next: decision unavailable}`.
- Click (router `clicks.rs` arm `approve`):
  1. Only `DISCORD_OWNER_ID` counts. Any other user: WARN `approval: click by non-owner`, ignored.
  2. On `session`, persist the grant BEFORE writing the decision. If the bot crashes between the
     two writes, the next turn has the grant; the harness only times out. The reverse order would
     tell the model "session" while the next turn lacks the grant.
     - a bundle key: `SessionStore::set_tools(+bundle)`, the `!tool` source;
     - any other key (`tool:merge_main`): `<session>/approvals/grants.json`, each entry tagged with
       the task's `base_sha` from `orchestrator/turn.json`; an entry counts only while that
       `base_sha` is the current task's, so a handover (new task) drops it with no write.
       Not `turn.json` itself: the harness rewrites that file during the turn and would lose a
       grant the click wrote (implementation note, 2026-11-28).
  3. `create_new` `<id>.decision.json` `{decision, by: "owner", at}`.
  4. Edit the card to its answered state. If the file already existed (a timeout won), the card
     shows that state instead. Late `session` click: still persisted, card reads
     "applies from the next turn".
- Turn start: the bot passes the active grants as `SAENGHARNESS_TOOL_GRANTS` (JSON keys: the
  `tools.txt` bundles as `bundle:<name>` plus the current task's `grants.json` keys),
  `SAENGHARNESS_APPROVAL_MODE` per `TurnKind` (`attended` for `Owner` and `Browser`, else
  `unattended`), `SAENGHARNESS_APPROVAL_TIMEOUT_S` and `SAENGHARNESS_APPROVAL_TOOLS` (the
  `approval_tools` list). The terminal scrub hides them from shells.
- Boot: a `*.request.json` with no decision and no live job is answered
  `{decision: "unavailable", by: "boot"}`, and its card is edited to expired. INFO
  `approval: expired at boot {id}`.

### Implementation notes (2026-11-28, P4H)
- Event wire shape (the bot parses it): `{"type":"approval_request","id","key","tool","timeout_s"}`,
  `{"type":"approval_wait","id","waited_s"}`, `{"type":"approval_decision","id","decision","by"}`
  (snake_case keys although `Event` fields are camelCase by default). The bot edits the card on
  `approval_decision` when `by` is not `owner` (timeout, unavailable).
- The requestable bundles are listed in the `request_tool` description, not in the system
  prompt: same cost, and `prompt.rs` stays as it is.
- `approved_once` on a bundle = its tools for the rest of this turn ("scope":"this turn only");
  `approved_session` = also the next turns (the bot wrote `tools.txt`).
- `tool:merge_main` in an unattended turn keeps today's end-of-turn gate (a durable card fits an
  absent owner); other `tool:` keys answer `approval_timeout` with `cause: unattended`.
- Unset `SAENGHARNESS_APPROVAL_MODE` = `unattended`; unset `SAENGHARNESS_APPROVAL_TOOLS` = no ask-tier key
  (today's behavior).

### State machine (one request)
`requested -> pending -> {approved_once | approved_session | rejected | timed_out | unavailable}`
(terminal; the decision file is the only writer-once state). The card's states mirror it.

## Architectural review: primary vs alternatives

| Option | Security | Latency | Tokens | Owner load | Build cost |
|---|---|---|---|---|---|
| A Primary: every tool visible, card on each restricted call | Every schema is an injection target, and the model tries what it sees. A card can be rubber-stamped | One owner round trip per ask-tier call | Every schema sent on every request (cached prefix, still context) | High: one card per call; fatigue leads to blind approves | Medium |
| B Restricted visibility only (today: role rows, `!tool`) | Smallest surface; hard by construction | None | Lowest | `!tool on` before the task, guessed up front | Built |
| C Hybrid (recommended): `Hidden`/`Ask`/`Allow` tiers + one catalog line + `request_tool` lazy disclosure + keyed session grants | Hidden stays hidden. An ask grants one key, never a whole tool. Hard guards are never askable | One round trip per key per session | One line until a grant, then the schema; one cache break per grant | One card per key per session | Medium (this design) |
| D Plan-time grants: the design gate lists the keys the task needs, approve = grants for the task | Owner sees the whole need at once | Zero mid-task | As C | Lowest: one decision per task | Small, on top of C (gate options) |
| E Auto-approver (LLM judge or risk score) | Injectable; a second model to fool | + one model call per ask | + judge prompt per ask | Low | Medium; rejected |

Recommendation: C now; D later as an option on the orchestrator design gate. A is the C
mechanism without `Hidden` and the catalog line, so C covers it. B stays the base: tiers sit
on top of the role rows and never widen them.

## Schemas returned to the model (tool result text)
Tool results stay text: a status tag, compact JSON on one line, and for runs the tool output
after it. The existing `[POLICY_VIOLATION]` prefix, `(strike n)` text and `[guard: <id>]` tag are
kept: the bot's fallback parser and the rule-guard pairing tests read them. `retry` is always set,
so the model never has to guess.

1. Guard blocked (soft):
```
[POLICY_VIOLATION] {"status":"guard_blocked","tool":"str_replace","targets":["src/lib.rs"],"class":"source","rule":"the orchestrator role does not write source files","state":"nothing was written","strike":1,"of":3,"repeat":1,"retry":"never_same_target","do_instead":"agent {agent: \"coder\", cwd: <worktree>, brief: {...}}","turn":"continues"} (strike 1) [guard: file_write]
```
   When the next refusal would hit the strike limit (`strike + 1 >= of`):
   `"warning":"one more refusal this turn ends the turn"`.
   Layer 4 restore: `"state":"2 changed files were restored"`.
1b. Skipped calls of the same response:
```
[NOT_RUN] {"status":"skipped","cause":"an earlier call in this response was refused","retry":"re-plan; call again only if still needed"}
```
1c. Circuit open (the last result before the turn stops; saved for the resume turn):
```
[POLICY_VIOLATION] {"status":"circuit_open","cause":"strike_limit","strike":3,"of":3,"turn":"stopped","next":"the owner decides on a card; do not repeat this action"} (strike 3) [guard: shell]
```
2. Approved once (tool output follows on the next line):
```
[APPROVED] {"status":"approved_once","key":"tool:merge_main","by":"owner","waited_s":42,"scope":"this call only","next_call":"asks again"}
```
3. Approved for session:
```
[APPROVED] {"status":"approved_session","key":"bundle:browser","by":"owner","waited_s":18,"scope":"this thread until !clear or !tool off","added_tools":["browser","browser_setup"],"next_call":"runs without asking"}
```
4. Rejected by owner:
```
[REJECTED] {"status":"rejected","key":"tool:merge_main","by":"owner","retry":"never this turn; a repeat is refused without a card","do_instead":"leave the branch for the owner and name it in your handover"}
```
   Repeat in the same turn: same payload with `"by":"cache"`.
5. Approval timeout (also `cause: "unattended"` with `waited_s: 0`, and `cause: "unavailable"`):
```
[NO_DECISION] {"status":"approval_timeout","cause":"timeout","key":"bundle:browser","waited_s":300,"retry":"not this turn; no new card for this key","card":"closed; ask again in a later turn or end the turn and name the need","do_instead":"go on without it"}
```

## Config keys (`config.example.toml`, read as `keys::NAME`)
- `[orchestrator] soft_block = true`: false = today's hard stop on every refusal (rollback switch).
  Reaches the harness as `SAENGHARNESS_POLICY_SOFT`.
- `[anvil] approval_timeout_s = 300` (30..=3600): `SAENGHARNESS_APPROVAL_TIMEOUT_S`.
- `[anvil] approval_tools = "bundle:browser,bundle:roblox,tool:merge_main"`: the ask-tier keys. A
  key left out falls back to today's behavior: a bundle stays `!tool`-only, and `merge_main`
  keeps its end-of-turn gate.
- Logging detail stays on the existing log level switch ([logging](../logging.md)).

## Implementation plan (one item per step; tests red first)
1. P1 Harness soft block (coder, ~3 h). Files:
   - `crates/harness/src/run.rs`: `stopped` only on `Hard`; turn-end soft note.
   - `crates/harness/src/policy_guard.rs`: `TurnLedger`, `fingerprint`, `ladder`, payloads.
   - `crates/harness/src/shell_guard.rs`: the evasion flag from layer 4/5.
   - `crates/harness/src/brief.rs`: `Attestation.violations`.
   - Tests in `crates/harness/tests/policy_guard.rs`:
     - a refused orchestrator `str_replace` on `.rs` leaves the next call running and the turn
       exiting 0;
     - background tasks are not killed below N;
     - the third strike exits 5;
     - a layer 4 catch of a refused target exits 5 (evasion);
     - quarantine exits 5;
     - `soft_block = false` keeps today's stop.
   - Also: `shell_guard.rs` (turn-end soft note) and `tools_agents.rs` (a child's soft block,
     then `status: done`).
2. P2 Bot soft-block handling (coder, ~2 h). Files: `crates/bot/src/orchestrator.rs`
   (`from_stdout` collects all events), `crates/bot/src/jobs.rs` (`handle_violation`: resume only
   on a hard stop, one notice per turn). Tests `crates/bot/tests/orchestrator_strikes.rs`,
   `crates/bot/tests/jobs.rs`:
   - a normal turn with 2 soft events gets one notice and no resume;
   - a hard turn still resumes or gates.
3. P3 Role text + prompts (writer, ~1 h).
   - Files: `assets/roles/*.md` (Boundaries lines: "is refused; at strike N your turn stops" in
     place of "stops your turn"), the warning payload text in `policy_guard::warning`, and
     `docs/orchestrator.md` §Pre-call file guard, §Shell guard and restore, §Kill-switch.
   - Tests: `roles::*` pairing, `system_prompt::*`.
4. P4 shared protocol `crates/common/src/approval.rs` + `crates/common/tests/approval.rs`, then
   P4H Harness approval core (coder, ~4 h). Files:
   - `crates/harness/src/approval.rs` (new): request/decision files, `create_new` CAS, poll,
     heartbeat, payloads;
   - `crates/harness/src/tools/mod.rs`: `approval_tier`, `request_tool`, the catalog line;
   - `crates/harness/src/run.rs`: dispatch hook;
   - `crates/harness/src/tools/merge.rs`: `merge_main` ask through the card when its key is listed.
   - Tests `crates/harness/tests/approval.rs`:
     - once, session and reject;
     - timeout, and a race won by the owner;
     - unattended mode, and a card that could not be posted;
     - a repeat refused from the cache;
     - an approval never runs a tool the policy guard denied;
     - session grants from the env.
5. P5 Bot card (coder, ~4 h). Files:
   - `crates/bot/src/approval_card.rs` (new);
   - `crates/bot/src/router/clicks.rs`: arm `approve`;
   - `crates/bot/src/backends/harness_turn.rs`: the tail watch and the grants/mode env;
   - `crates/bot/src/session.rs`: grant into `tools.txt`;
   - boot expiry in `crates/bot/src/lifecycle.rs`.
   - Tests `crates/bot/tests/approval_card.rs`:
     - a non-owner click is ignored;
     - the decision file is written once;
     - a session grant persists before the decision;
     - the `!tool` card and the next turn's env agree (one-resolver rule);
     - a late click after a timeout;
     - boot expiry.
6. P6 Docs, config (writer, ~1 h).
   - Files: `config.example.toml` (3 keys), `crates/common/src/config/keys.rs` (via the coder of
     P1/P4, source class), `docs/harness.md` (§tool approval), and `docs/orchestrator.md`.
   - `docs/llm-feedback-triage.md` §16: mark it as designed here.
   - Order: P1 then P2 ∥ P3; P4 then P5; P6 last. P1 and P4 both touch `run.rs`, so they run in
     sequence.

## Verification
- `cargo test -p harness --test all policy_guard`, `... shell_guard`, `... tools_agents`, `... approval`
- `cargo test -p bot --test all orchestrator_strikes`, `... jobs::a_violation`, `... approval_card`
- `cargo test -p harness --lib roles` (pairing), `cargo test -p harness --test all system_prompt`
- `cargo xtask gate --only check-config`
- Optional, by hand: smoke S11.266/S11.274 updated (exit 0 + one soft line, then exit 5 at strike 3);
  a test-channel card post. A real client click stays unverified.

## Decisions (defaults; the owner may change any at the gate)
- D-S1 Soft block on by default, with `soft_block = false` as the rollback.
- D-S2 The rest of a response after a refusal is skipped, not run. Alt: run calls that do not
  depend on it. The harness cannot tell which those are.
- D-A1 First consumers: `request_tool` for `!tool` bundles, and `merge_main` "ask". Alt: bundles only.
- D-A2 Default timeout 300 s, then `approval_timeout`; the card closes and there is no auto
  resume. Alt: the card stays open and a late answer starts a resume turn.
- D-A3 Only the top-level agent raises cards; a child asks its caller. Alt: child cards, with
  a cap of open cards per thread.
- D-A4 Unattended turns (goal loop, policy resume, bot) never wait: `cause: unattended` at once.
- D-A5 The refused/timed-out cache is per turn, not per session. The model's history carries
  the outcome to later turns.

## Risks
- Forgery ceiling: no sandbox. A same-user shell could write `<id>.decision.json` or `tools.txt`.
  Mitigations:
  - a 128-bit request id;
  - a decision counts only while its request is pending in this process;
  - roles' file tools and R7 deny `agent_state` writes.
  base3 is unguarded, so for base3 the card is UX, not a security boundary. Same ceiling as today.
- Card fatigue: keyed session grants and D (plan-time grants) cut the number of cards.
- Mid-turn tool list change breaks the prompt cache once per grant.
- A wait longer than the provider's cache TTL re-bills the prefix. Keep `approval_timeout_s` at
  or below the TTL.
- An owner message typed while a card is pending is queued until the turn ends (today's job
  queue). The card says to use the buttons.
- Soft blocks raise the number of LLM steps per turn. The strike limit and `MAX_AGENT_STEPS` cap them.
