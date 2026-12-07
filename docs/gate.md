# Owner gates (M6.1, M6.2)

A turn that needs an owner decision parks its thread as a durable gate (SQLite `gates`); the
owner's answer (card button or typed reply) resolves it and resumes the work; a stale gate gets
one reminder. Covers the store, markers, card and remind loop.

## Where
- `crates/bot/src/gate.rs`: `GateStore`, `Gate`, `Status` (`open|resolved|superseded|closed`),
  `GateError` (`NoRepo|NoQuestion|Db`), `SCHEMA` (table `gates`, PK `(repo_key, num)`, last in
  `crate::MIGRATIONS`), `GATE_CONTRACT`, `MARKER`=`SAENGHARNESS_GATE`, free fns `repo_key`,
  `resume_block`, `owner_text`, `option_text`, `gate_notice`, `remind_text`, `sweep_gone`; store also
  `find`, `with_id`, `set_message`, `due_reminders(hours, now)`, `mark_reminded`.
- `crates/bot/src/gate_card.rs`: card (`layout`, `view`, `classic`, `post`, `post_or_notice`,
  `repaint`), button answer (`press` -> `Pressed::{Turn,Already,Missing}`), typed answer
  (`Replies::answer`), reminder (`remind_once`, `remind_loop`), `REMIND_HOURS_KEY`,
  `REMIND_CHECK_S`=1800, `REMIND_LOOP`=`gate_remind`.
- `crates/bot/src/loop_runs.rs`: `LoopRuns` (SQLite `loop_runs`: name, last_run), due time of
  periodic loops across restarts.
- Caps: question 1000 chars, resume_when 300, options 20 x 4096, kind 40; `KEEP_CLOSED`=20 per repo.
- Tests: `crates/bot/tests/gate.rs` (store, markers, ask_user, resume, thread gone);
  `crates/bot/tests/jobs.rs` (followup no-burn, `a_gate_marker_drops_the_followup_chips_card`); `crates/bot/tests/gate_card.rs` (card text,
  split, buttons, press, router click, dispatcher reply, repaint, classic fallback);
  `crates/bot/tests/gate_remind.rs` (due, text, mark, `loop_runs`). Smokes: S6.9
  `tests/smoke_gate.rs`, S6.1 `tests/smoke_gate_card.rs` (test channel).

## Flow
- Key: `gate::repo_key(cwd)` = `common::repo_identity` repo key (git remote, else path); calls git,
  so callers use `spawn_blocking`. No bound folder = `""`; `open` with `""` = `GateError::NoRepo`.
- Ids: `g<num>`, num = per-repo MAX+1, never reused.
- `open`: supersedes the thread's open gate, inserts, prunes closed rows past the latest 20
  (open rows never pruned).
- `resolve(repo, id, answer)`: open only; else `None` + WARN. `resolve_and_prompt` /
  `resume_prompt_for_reply(repo, channel, reply)`: resolves the thread's open gate, returns
  `resume_block` + `\n\n` + reply (no gate: reply unchanged). `resume_block` opens with
  `RESUME_HEADER` and ends with `RESUME_END`; a rollover turn lifts that span to before the
  handoff seed (`claude::run::seed_then_prompt`, feedback theme 9), so the fresh session reads
  the answer first.
- Rule hook owner text (unattended-run D2): `jobs.rs` writes `rule_hook.json` `owner_prompt` =
  `gate::owner_text(job.prompt)`. A prompt starting with `RESUME_HEADER` gives every line from
  `Question: ` up to the last `\nResume condition: ` (multi-line question/answer kept) + `\n\n` + the text after `RESUME_END` (header, `Resume condition:`,
  closing line dropped), so a card approval grants R4/R5/R6 for what the question names; INFO
  `rule hook: owner text from gate` (job, channel, len). Any other prompt passes unchanged. The
  post-turn `rule_check` still reads the raw `job.prompt`. Unit tests: `gate::tests` in
  `crates/bot/src/gate.rs` (`cargo test -p bot --lib gate::tests`).
- `close_for_thread(channel)`: all repos, open rows to `closed`.
- `gates_block(repo, channel)`: open gates of the repo, `(this thread)` tag; `None` when none.
- Damaged row (bad options JSON, unknown status): skipped, WARN `gate: row skipped`.

## Card (`gate_card`)
- Components V2 container: head `### ⏸ รอ owner ตอบ` (answered: `### ▶ ตอบแล้ว` + ✅ on the
  chosen option, grey accent), question, numbered options `**A.**`.., resume_when, `FOOTER`;
  one Secondary button per option, 5 per row; custom id `saengharness:gate:{id}:{i}:{repo_slug}`
  (`repo_slug` = readable part + sha1[..8], <= 69 chars). Not ephemeral.
- Never cut: text past one display goes to plain lead messages first (`cards::split`, whole lines,
  long options wrapped); the lead is fixed at the widest state so a repaint only edits the card.
- V2 refused (HTTP 400): classic embed + same buttons (post and repaint). Post fails entirely:
  `gate_notice` text instead (`post_or_notice`). Message id saved via `set_message`.
- Button: router kind `gate` -> `Router::gate` (`router/clicks.rs`): `press` resolves with the
  option's full text, card edited in the interaction response, the resume prompt sent as a turn
  in `gate.channel_id`. Already answered: ack + `ALREADY` in the channel; unknown: ack + WARN.
  Non-owner: router owner guard (silent ack).
- Typed reply: `Dispatcher::with_gate_replies` -> in a thread, `Replies::answer` swaps the
  prompt for `resume_block` + reply when the thread's repo (`load_pending_repo` -> `repo_key`) has
  an open gate there, then repaints the card.

## Remind loop
- `SAENGHARNESS_GATE_REMIND_HOURS` (`[saengharness] gate_remind_hours`) 24, 0 = off
  ([config](config.md)). Started once at first READY (`lifecycle::start_gate_remind`), needs
  the main channel + gate store.
- Every 1800 s (`loop_runs` row `gate_remind`, so a restart keeps the wait): every open gate
  older than the hours and never reminded goes into one `remind_text` message (chunked) in the
  main channel; marked `reminded_at` only after the send succeeded (failure retries next check).
  One reminder per gate.

## Wiring (`bot::jobs`)
- After a turn, before `SAENGHARNESS_MEMORY` (pipeline order), also on error results:
  `apply_markers` strips every `SAENGHARNESS_GATE {json}` line (`memory::curated::take_markers`,
  `MarkerAt::Anywhere`: a marker anywhere in a line, each occurrence one payload); first valid one opens the gate,
  bad ones WARN `gate: marker ignored` and are named on the turn-end "fix markers" button, whose
  turn quotes them to the model ([marker feedback](harness.md#marker-feedback), owner 2026-11-13;
  [owner-pressed](prompt-injections.md#owner-pressed-never-automatic) since 2026-12-07). Marker options: strings and
  integers only.
- Tag form (job 649cf379, deepseek 2026-10-31: `<SAENGHARNESS_GATE>{json}</SAENGHARNESS_GATE>`): the job
  pipeline runs `memory::curated::untag_markers` before every marker step (goal, gate, memory,
  preference), rewriting any `<SAENGHARNESS_X>body</SAENGHARNESS_X>` into the line `SAENGHARNESS_X body`
  (multi-line body folded; open tag without close = `SAENGHARNESS_X ` in place; a tag inside a code
  span or fence is text, left as written). Tag name is case-insensitive (jobs 3a4746e4,
  069c4e79, deepseek 2026-11-08: `<saengharness_gate>{json}</saengharness_gate>`); the line comes out
  upper-case.
  `harness::marker_only` counts a tag-only reply as marker-only. Tests
  `memory/tests/curated.rs::untag_markers_rewrites_a_marker_tag_into_the_line_form`,
  `bot/tests/jobs.rs::a_gate_marker_written_as_a_tag_opens_the_gate`; smoke S11.107.
- No marker but harness `ask_user` events: `from_ask_events` opens one gate (questions joined,
  options of the first). An option object keeps its `description` next to the label — `label
  (description)`, the text `cards::option_line` renders on the ask card (owner report 2026-11-11:
  a card listed bare `A`/`B`/`C`); a blank or missing one is the bare label. Test
  `bot/tests/gate.rs::ask_events_keep_each_options_description`, smoke S6.19. A harness plan sent through `ask_user` makes one too: the plan approval gate
  ([harness](harness.md#plan-approval)).- Gate opened: `gate_card::post_or_notice` (card, plain notice on failure; no store: notice)
  instead of the ask card. Followup chips drop the same turn a gate opened (marker = reason
  `gate card wins`, `ask_user` = `ask card wins`; fix 2026-10-27 — the marker case used to post
  the chips card under the gate card, job 3ff534f1), and auto-continue skips while the thread
  has an open gate (`followup_source(result, asked, gate_open)`, `owner_must_answer`).
- Orchestrator merge card (`phase::open_merge_gate`, `jobs.rs` after `apply_markers`): an orchestrated turn whose
  reply opened no gate and whose `orchestrator/merge_request.json` `{branch, head, asked_at}` exists, with no open
  `orchestrator_merge` gate on the channel, makes the bot open that gate itself (options `merge` / `keep branch`; no
  LLM marker needed, no timeout, the row survives a restart); it is `opened`, so the card post and goal-loop pause
  follow. INFO `orchestrator.merge_gate: card opened`; unreadable request = ERROR, no gate. `phase::answer_merge_gate`:
  `merge` stores `<branch>@<head>`; `keep branch` writes `merge_declined.json {branch, head, at}` and deletes the
  request. `phase::on_turn_end` clears the approval once no request file is left. Tests
  `bot/tests/orchestrator_phase.rs` (`a_merge_request_opens_one_gate_that_survives_a_restart` and 2 more),
  [design](designs/orchestrator-merge-card-no-timeout.md).
- `lifecycle`: `ThreadUpdate` archived/locked and `ThreadDelete` call
  `Jobs::close_gates_for_thread`; `on_ready` runs `Jobs::sweep_gates` (via `sweep_gone`) before
  `recover_pending`: Closed/Gone close, Open keeps, lookup error keeps (WARN).
- `Backends::with_gates` (built in `lifecycle/wiring.rs`); `RunBackend::gates()` default `None`.

## Not yet (owner of the gap)
- Dashboard open-gates field and refresh on answer/close: no gate field on the dashboard yet.

## Logs (grep `gate:`)
- INFO `gate: opened` (repo, gate, channel, kind), `gate: resolved`, `gate: notice posted`,
  `gate: closed gates pruned`, `gate: card posted`, `gate card: posted`,
  `router: gate answered by button`, `gate: answered by reply`, `gate: reminder sent`, `gate: closed for gone thread`, `gate: thread gone` (channel,
  closed, reason), `gate: startup sweep done` (closed).
- Kind answer hooks: `GateStore::set_answer_hook` (any number; `budget::Budget::attach` for
  `budget`,
  `orchestrator::phase::attach` for `orchestrator_design` on a thread with
  `orchestrator/turn.json`, [orchestrator](orchestrator.md#phase)) all
  run on `resolve` of a gate with a non-empty kind, each filtering its own kind ([budget](budget.md)); kind `orchestrator_strike` = the strike-limit card of a policy violation ([orchestrator](orchestrator.md#kill-switch), `orchestrator::attach` logs its answer); kind `capability_gap` = an orchestrator's report that no role may do an action (the `next: capability_gap` of a role-aware refusal, [orchestrator](orchestrator.md#role-aware-refusals-design-role-guidebook-d3d6)): no hook, the owner's answer resumes the thread like any gate;
  WARN `gate: kind answer skipped` (no hook at all).
- WARN `gate: marker ignored` (reason), `gate: ask_user not parked`, `gate: resolve skipped`
  (not open / unknown id), `gate: card message not saved`, `gate: row skipped`,
  `gate: sweep skipped`, `gate: thread lookup failed`, `gate: marker step failed`,
  `gate: resolve failed`, `gate: read failed`, `gate card: v2 refused; sending classic`,
  `gate card: not posted; sending the notice`, `gate card: notice not sent`,
  `gate card: repaint failed`, `gate: reminder not sent; retry next check`,
  `lifecycle: main message not sent` (what `gate reminder`), `router: click acked only` (no gate store / gate not found),
  `loop_runs: read failed; due now`, `loop_runs: run not saved`; ERROR
  `gate: remind loop not started`, `gate: close for thread failed` (SQLite fault;
  the turn goes on without the gate).
- Owner says a thread hangs on a question: grep `gate: opened` with its channel, then
  `gate: resolved` / `gate: closed`; none means the gate is still open.

## Notes
- Rows in bot.db keyed by repo key, not per-repo JSON files.
- Marker options: `true`/`false` refused.
- Card never cuts text: lead messages + wrapped option lines.
- Reminder lists the full question.
- Due time of the remind loop in `loop_runs` (survives a restart).
- Resolution runs SQLite inline on the async task (short single-row writes).
