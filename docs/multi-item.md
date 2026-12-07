# multi-item requests (owner 2026-11-16, gate B)

An owner order that enumerates several tasks gets a per-turn planning block: triage every item,
do the important and easy ones first, run independent items in parallel sub-agents on their own
branches, the main agent merges and reviews. Owner's reason for a per-turn block over a rule
alone: on long jobs the backends forget a standing rule. Both exist: the rule in
`assets/prompts/backend_rules.md` § Multi-item requests (reaches every backend in every repo,
synced to `~/.claude/CLAUDE.md` / `~/.gemini/GEMINI.md`) and the block, which the rule names as
the live copy.

## Where
- `crates/bot/src/multi_item.rs`: `detect(prompt) -> Option<usize>` (item count), `block(n,
  orchestrator)` (English, [prompts to backends](i18n.md#prompts-to-backends)),
  `maybe_inject(prompt, enabled, orchestrator)` (`orchestrator` = the job's
  `Summary.mode`, [orchestrator mode](orchestrator.md#mode); returns the prompt unchanged when
  `sequential_order` finds an owner phrase, [Sequential opt-out](#sequential-opt-out)),
  `HEADER` = `[Multi-item request`, `KEY` = `keys::SAENGHARNESS_MULTI_ITEM_PLAN`, `MIN_ITEMS` 2.
- Wiring: `jobs.rs` `run_job` runs `maybe_inject_at` on the owner's text alone and adds the
  block to the `[Harness context ...]` section, after the goal / gates / preferences blocks
  ([prompt-injections](prompt-injections.md#turn-start-blocks)), every backend, repo or not; `RunBackend::multi_item_plan()` (default `true`;
  `Backends` reads the key). INFO `multi-item: planning block injected` `items=N orchestrator=`.
- Transcript: `session::transcript::INJECTED_BLOCK_HEADERS` holds `HEADER`, so the stored prompt
  and a compacted replay keep the owner's words only.
- Setting: `[saengharness] multi_item_plan` (`config.example.toml`, default `true`; [config](config.md#keys-configkeys)).

## Detector
- Bot-assembled text never counts (triage 20): `maybe_inject` returns the prompt unchanged for a self-repair turn (`self_repair::is_repair_turn`, INFO `multi-item: block skipped` reason=self-repair); `detect` stops at the first line (outside a fence) starting `## Attachment:`; `attachments::prompt` puts the owner's caption and forwarded text before every attachment block.
- An item = a line outside ``` fences and attachment sections whose trimmed start is an ordered marker + delimiter + space
  or end of line: `1.` `1)` `(1)` `1:`; `A.` `a)` `(B)`; Thai consonants `ก.` `ข.`; `ข้อ 1` /
  `ข้อที่ 1` (optionally `.`/`:`/`)` after the number).
- Markers must count up from the first value (1, A, a, ก) with no gap; the longest run counts
  (a list the owner restarts `1. 2. 1. 2. 3.` = 3). So `v1.2`, a lone `2.`, `1.rs`, a number
  inside prose and `1. one / 3. three` are not items. Under `MIN_ITEMS` = none.
- Not detected on purpose: `-`/`*` bullets (no order the owner asked for), Roman numerals,
  numbered items inside one line.

## Sequential opt-out
Owner 2026-11-29 (phrase set A): the owner's own words order sequential / no-parallel work =
`maybe_inject` appends no block (`detect` still runs first; the prompt goes as is). The standing
rule in `backend_rules.md` § Multi-item requests names the same exception (no triage, no
sub-agents, owner's numbering).
- Thai (`SEQUENTIAL_TH`, 11): `ทำตามลำดับ` `ทำเรียงตามลำดับ` `ทีละข้อ` `ห้ามขนาน` `ห้ามทำขนาน`
  `ห้ามรันขนาน` `ไม่ต้องขนาน` `ไม่ต้องทำขนาน` `อย่าขนาน` `อย่าทำขนาน` `ไม่ขนาน`. Compared after
  removing ALL whitespace from phrase and text. The first three (`NEGATABLE`) do not count when
  directly preceded by `ไม่ต้อง` or `ไม่` (`ไม่ต้องทำตามลำดับ` keeps the block); the rest are
  negations already.
- English (`SEQUENTIAL_EN`, 5): `one at a time` `sequentially` `no parallel` `do not parallelize`
  `don't parallelize`. Case-insensitive, whitespace runs = one space, U+2019 = `'`, whole words
  only (char before and after the match is not alphanumeric). `in order` is NOT in the set (`in
  order to`).
- Owner words only: the check runs on `session::transcript::strip_injected_blocks(prompt)`, and
  lines inside ``` fences are skipped (same fence rule as `detect`). A phrase only in an appended
  injected block (`[Owner preferences`, ...) or only in a fence does not opt out.
- INFO `multi-item: block skipped (owner ordered sequential work)` `items=N phrase=<matched>`.
- Job memory (review D1, fixed 2026-11-29, MS.W2): the job-memory block a resumed turn carries
  (`memory::job_memory::HEADER` = ``## Job ` ``) is in `INJECTED_BLOCK_HEADERS`, so a phrase in an
  earlier job's request no longer opts out. Trade-off: an owner message with its own blank line
  then a line starting ``## Job ` `` is cut there, like every other header.
- Known limits (review 2026-11-29, not fixed): attachment and forwarded text count as owner words; English negation (`not sequentially`) and
  `non-sequentially` still opt out. Matched phrase = first hit in list order, not text order.
- Tests: `multi_item::tests::an_owner_ordered_sequence_gets_no_block`,
  `multi_item::tests::a_phrase_in_an_earlier_jobs_memory_keeps_the_block`,
  `jobs::a_sequential_order_gets_no_multi_item_block`.

## Block (`block(n, orchestrator)`)
Owner changed the template on 2026-12-04 (verbatim, English). Header:
`[Multi-item request (N items; do not recount) — Overrides all prior ordering rules]`
then steps 0-5: 0 fast-path = tiny/unsplittable request (two 1-line edits): output `single-pass`,
execute directly; 1 triage (before any edit), 1 line per item `<id>: size S|M|L, priority
P1|P2|P3, parallel yes|no (<touched_files>)` — P1 blocker, P3 nice-to-have, a read-only item is
executed directly (no sub-agent/worktree), an owner `!` command (`!goal`, `!browser`, `!auto`) is
listed for the owner, not executed; 2 execution order = priority (P1>P2>P3) then size (S>M>L),
ignoring the owner's numbering or "easiest first", an owner question goes to a gate at once, a
shared exclusive resource (checkout/device/emulator/server) or common blocker = `parallel no` +
dependency chain, serial; 5 final report in the owner's numbering `<id>: done | partial (branch,
last_sha, resume_cmd) | skipped (reason)`, all N items accounted for. Steps 3 and 4 are the
per-mode constants, written as terse bullets (`3. Parallel:` then `   - ...` lines): 3 parallel = one sub-agent per independent item (`agent` `run_in_background` or the repo's
mechanism), CRITICAL in a git repo its own worktree on its own branch (`git worktree add <dir>
-b <branch> HEAD` then `agent {cwd: "<dir>"}`, `agent {read_only: true}` for a reader; owner
2026-11-16, enforced by the harness [worktree guard](harness.md#sub-agents)), never two agents on
one file, 4 the main agent integrates (brief diff review, `--no-ff` merge, one project check on
the merged tree; one batched doc pass at the end is fine), step 5 above. The no-ceremony
clauses (read-only, owner-only, shared resource, partial, count, ordering) are feedback theme 7
([llm-feedback-triage](llm-feedback-triage.md), 10 rows / 4 models / 4 repos, 2026-11-24).
- Orchestrator form (O.M7b, `ORCHESTRATOR_PARALLEL` / `ORCHESTRATOR_INTEGRATE`; steps 0, 1, 2, 5
  and the header unchanged): 3 = `notebook {action: "plan", items: [...]}` first, one role
  sub-agent per `parallel yes` item with a `brief`, never a free `prompt` (the brief guard refuses
  it and a base3 child): `agent {agent: "coder", cwd: "<dir>", brief: {work_item: "W1", kind:
  "new", goal, files, acceptance, report}}`, a scout `agent {agent: "scout", read_only: true,
  brief: {kind: "investigate", ...}}`, `files.write` scopes may not overlap, `parallel no` items
  to one coder briefed in order; 4 = read each `attestation`, a `reviewer` brief per item, a fail
  back to the same coder (`send_message` `kind: "revision"`), `notebook {action: "verdict"}`,
  name each accepted branch with verdict + evidence ids in the report (the orchestrator may not
  merge source itself: `merge_branch` into its integration branch, then `merge_main` into main after the
  drift review; no shell merge or push). Budget 2,900 chars (direct form 2,700).

## Relation to other mechanisms
- The `agent` tool has no nesting (`SAENGHARNESS_AGENT_DEPTH`): a sub-agent spawned for an item
  cannot spawn its own; the block says the main agent is the integrator for that reason.
- The `agent` tool refuses a child without its own worktree in a git repo and blocks a child's
  write into the parent's tree ([harness](harness.md#sub-agents), owner 2026-11-16): the block's
  step 3 is the live reminder, the tool is the guard.
- Claude / agy threads get the same block; their own sub-agent tools (Task, `gemini_subagent`)
  are what "the repo's own sub-agent mechanism" means there.

## Tests and smoke
- `crates/bot/src/multi_item.rs` `tests::*` (detector positives, negatives, restarted list, the
  block's five steps, the theme-7 clauses + a 2,700-char budget, the switch, the orchestrator
  form: brief calls present, `agent {cwd}` / "you do yourself" gone, steps 1/2/5 identical).
- `crates/bot/tests/jobs.rs::an_enumerated_order_rides_with_the_multi_item_block_after_the_goal_blocks`
  (fake backend: block after the goal blocks, once, repo or not, one item = none, setting off =
  none, `strip_injected_blocks` gives the owner's words back); seen red with the injection
  disabled (`multi-item block` expect).
- Smoke S11.177 `tests/smoke_multi_item.rs`: a real `Backends::run` harness turn on a stub
  provider with a three-item prompt; the request body the model received ends with the block.
  The same run is S11.257: the theme-7 clauses are in that body and the suite-gate line
  ([harness §Rule hook](harness.md#rule-hook)) follows the block.
- `multi_item::tests::an_owner_ordered_sequence_gets_no_block` (every phrase of both lists skips
  the block, Thai with inner spaces, English upper-case / curly apostrophe; fence, appended
  injected block, `ไม่ต้องทำตามลำดับ`, `in order to`, `nonsequentially` keep it) and
  `crates/bot/tests/jobs.rs::a_sequential_order_gets_no_multi_item_block` (fake backend).
