# Design: brief kind `resume` and the evidence table after compaction

Triage items 12 and 13 of [llm-feedback-triage](../llm-feedback-triage.md). Code refs checked on
`main` `39a961c5` (2026-11-30).

## Goals
- G1 (item 13): an orchestrator restarts a role child that died on an infra error (provider
  stream error, session limit) with no made-up defect and no revision counted.
- G2 (item 13): the restarted child re-checks the worktree state before it acts. It never trusts
  a stale progress note (#84 #109).
- G3 (item 12): after a compaction, a child still sees which evidence id belongs to which command,
  its exit code and decisive line. Report citations stay checkable (#97 #99 #102 #111 #112).
- G4 (item 12): a finished `task_output` result carries an `evidenceId`, as a foreground
  `run_terminal_command` does (#128).
- G5 (item 12): coder and reviewer reports may cite `path:N` for read evidence (#82 #114), as
  investigate reports already do.

## Non-Goals
- Automatic retry of a dead child by the harness. The orchestrator decides. A provider outage can
  last longer than one retry.
- Evidence ids on `read_files` / `code_search` results. A read proves file content, and `path:N`
  covers that (G5). An id per read adds a JSONL row per call for no check.
- Changing the compaction budgets or the summary format beyond the added evidence block.
- Stopping provider errors themselves (`crates/common/src/llm/recovery.rs`).

## Design

### D1. Brief kind `resume` (item 13)
- `kinds_for` in `crates/harness/src/brief.rs` (the only kind list; the unused `brief::KINDS` was
  removed 2026-12-04) lists `"resume"` for `coder`, `writer`, `reviewer` and `scout`.
- Allowed only when the target item is `interrupted`, or the agent's last run ended without a
  `SAENGHARNESS_REPORT` line (no report recorded since its last brief). Anything else is refused:
  `resume only follows a run that died without a report; use revision for defects`. This stops
  `resume` from being used as a free revision.
- `notebook::on_brief` (`crates/harness/src/tools/notebook.rs:775`) does not raise `revisions` or
  `review_fails` for `resume`. It raises a new `Item.deaths: u32` field (serde default 0) and sets
  the status back to `working`.
- The cap: `deaths >= 3` blocks another `resume` with `Blocked::Deaths`. The refusal text says
  `3 infra deaths on <item>: close the agent and brief a new one, or ask the owner`. The value is
  a constant, not config (YAGNI). A config key can come later if the owner wants one.
- `send_message` to the same agent is the only route: `resume` keeps the child's session, so
  its own context (when it survived) is reused. `agent` with `kind: "resume"` (a new child) is
  refused. A new child gets `new` with the old item.
- Render (`brief::render`): the heading `# Brief W1 — coder (resume)`, then a fixed block before
  Goal: "Your previous run on this item ended without a report (infra error). Before anything
  else: run `git status --short` and `git log --oneline -5` in your worktree, compare with the
  brief, and continue from the real state. Do not redo committed steps." The rest of the brief
  (goal, files, acceptance) is the orchestrator's original brief: `resume` may omit `goal`,
  `files` and `acceptance`, and then the stored `agents/<name>/brief.json` fills them.
- The digest and `notebook view` show `deaths` next to `revisions` (`W1 | working | ... | rev 1 |
  deaths 2`).
- Attestation: a `resume` report is attested like `new`/`revision`, with the same owner rules.
- Role-orchestrator skill (Brief step 2 and Notebook step 5): "a child that died without a report
  (status `interrupted`, or `task_output` ended with no report line): `send_message {to, brief:
  {work_item, kind: \"resume\"}}`; never a revision with a made-up defect."

### D2. Evidence table after compaction (item 12a)
- Source: `<child session dir>/evidence.jsonl` (`brief::EVIDENCE_FILE`, `issue_evidence` at
  `brief.rs:671`). It is already per session, in order, with the id, command and exit code.
- Where: `compact::compact_messages` (`crates/harness/src/compact.rs:713`) returns
  `summary_text`. The caller at `compact.rs:978` appends one block to the summary when the
  session dir has an evidence file:
  ```
  Evidence ids issued so far (cite exactly these):
  E1 exit 0 `cargo test -p common --test all efficiency` — test result: ok. 39 passed
  ...
  ```
- Per row: the id, exit code, command clipped to 120 characters, and the decisive line. The
  decisive line is the last non-empty output line, clipped to 120 characters. `Evidence` must
  store it: add `last_line: String` (serde default empty) to the record at issue time.
- Cap at the last 40 rows, plus a header line `(<n> earlier ids omitted)` when more exist.
- Only for sessions with an evidence file, which means role children. The owner's top-level
  session has none, so nothing changes there.
- The summary stub `ran command: <50 chars>` (`compact.rs:314`) gains the id when the tool result
  carried one: `ran command (E7): ...`. The id is read from the result JSON's `evidenceId`.

### D3. `task_output` evidence (item 12b)
- When `task_output` returns a finished task (`status` exited/killed/completed with an exit code),
  call `issue_evidence` with the original command and its exit code, and add `evidenceId` to the
  result. The bg registry (`crates/harness/src/tools/background.rs`) has the command text.
- Issue once per task: a second `task_output` on the same finished task returns the same id. The
  registry stores it.
- Sub-agent tasks (`agent` with `run_in_background`) are not commands: no id.

### D4. `path:N` citations (item 12c)
- `brief::id_tokens` already ignores non-`E<n>` text. Text with no id goes to `uncited`, which is
  not a mismatch.
- Change: an evidence entry matching `^[\w./\\-]+:\d+(-\d+)?` is counted as `read` evidence. It
  is listed as `<n> file:line citations (not checked)`, not under `uncited`.
- Role-coder and role-reviewer skill Evidence sections: "read evidence: cite `path:line`; command
  evidence: cite the `E<n>` id".

## Implementation plan
1. D1 (one coder): `crates/harness/src/brief.rs` (KINDS, role table, render, check), 
   `crates/harness/src/tools/notebook.rs` (`Item.deaths`, `on_brief`, `blocked`, digest),
   `crates/harness/src/tools/agents.rs` (refuse `resume` on `agent`, fill from stored brief),
   `assets/skills/role-orchestrator/SKILL.md`, `docs/orchestrator.md`.
   Tests (`harness --test all`):
   - `brief::resume_renders_the_state_check_block`
   - `notebook::a_resume_counts_a_death_not_a_revision`
   - `notebook::resume_is_refused_after_a_report_or_at_three_deaths`
   - `tools_agents::agent_refuses_kind_resume`
2. D2 + D3 + D4 (one coder): `crates/harness/src/brief.rs` (`Evidence.last_line`, `path:N`
   counting), `crates/harness/src/compact.rs` (evidence block, stub id),
   `crates/harness/src/tools/background.rs` (task_output id), `crates/harness/src/tools/terminal.rs`
   (pass last line to `issue_evidence`), `assets/skills/role-{coder,reviewer}/SKILL.md`,
   `docs/harness.md`. Tests:
   - `compact_history::the_summary_lists_issued_evidence_ids`
   - `compact_history::the_evidence_block_caps_at_40_rows`
   - `tools_exec::a_finished_task_output_carries_one_evidence_id`
   - `brief::file_line_citations_are_counted_as_read_evidence`
   
   Steps 1 and 2 both touch `brief.rs`, so they run serially: step 1 first, then step 2 rebased
   on it.
3. Docs: `docs/llm-feedback-triage.md` items 12 and 13 marked done.

## Verification
- `cargo test -p harness --test all brief::`
- `cargo test -p harness --test all notebook`
- `cargo test -p harness --test all compact_history`
- `cargo test -p harness --test all tools_exec`
- `cargo test -p harness --test all tools_agents`

## As built (2026-11-30)
- D1 merged `8ba6260e`. Dead run = item `interrupted`, or neither `last_report` nor `last_review`
  carries the agent's latest brief id `R<seq>`. `Brief.goal` is `serde(default)`; `fill_from` also
  fills context, constraints, report, specialty, persona. `agent` with `resume` refused in
  `agents::check_brief`. A cap hit does not close the agent. A reviewer `resume` raises `deaths`
  but keeps the item `in_review` (not `working`); `resume_verdict` requires the item's holder.
- D2-D4 merged `3406fed9`. The evidence block sits after `</conversation_summary>` (summary parsing
  never reads it); `run.rs` `push_digest` re-adds it after each compaction, one block only
  (`agent_loop::a_childs_compaction_carries_one_evidence_block`). `task_output` issues an id only
  for `Exited(Some(code))`: a killed task gets none.
- Q1/Q2 approved as written: cap 3 constant, resume allowed whenever no report was recorded.

## Open questions (owner)
- Q1: is a cap of 3 deaths per item right, and should it be a config key?
- Q2: should `resume` also be allowed after a guard stop (`policy_violation`), or only after an
  infra death? This design allows only "no report recorded". A guard stop with no report would
  qualify, so the orchestrator could resume a violator. The alternative is to refuse `resume`
  when the last run ended in `policy_violation`.
