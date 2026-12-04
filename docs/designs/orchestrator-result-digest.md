# Design: agent-result digest for the orchestrator (triage item 21)

Triage item 21 of [llm-feedback-triage](../llm-feedback-triage.md) (rows #5 #55): the orchestrator's
context grows until a rollover happens mid-task. Code refs checked on `main` `b798e7a8` (2026-11-30).

## Measurement (this repo, 2026-11-30)
- Orchestrator session `main.json` of one 3-task turn: 581 KB, 322 messages. Tool results came to
  332 K chars:
  - `run_terminal_command`: 181 K (60 %, 100 calls).
  - `task_output`: 88 K (29 %, 18 calls). Average 4.9 K per call, peak 10.4 K.
  - `read_files`: 19.5 K (6 %, 3 calls).
  - `agent`: 8.5 K. `notebook`, `merge_branch`, `send_message`: under 2 K each.
- One `task_output` result holds the child's whole prose answer and the `SAENGHARNESS_REPORT` line,
  then the attestation. In the attestation, each evidence entry quotes the full command text,
  including heredoc bodies and test sources. A single entry can be 3 K chars, for example an `E15`
  that embedded a python patch script.
- Shares of the 88 K were not split exactly; a measuring script was refused by R7 (see Risks). Read
  by eye, the attestation evidence text and the prose before the report make up most of each
  result.

## Goals
- G1: a finished role child's result reaches the orchestrator as a digest of at most about 1.5 K
  chars: status, acceptance, evidence ids, defects, blocked lines, the attestation verdict and its
  mismatches. The full text stays on disk.
- G2: attestation evidence entries name the command in one line clipped to 100 chars, never its
  heredoc body.
- G3: everything needed to accept, revise and merge stays in the digest or the notebook, so the
  orchestrator never has to re-read a full result to act.
- G4: one log line per digest with raw and sent sizes, so the saving can be measured.

## Non-Goals
- The orchestrator's own `run_terminal_command` output (60 %). It already runs through the
  efficiency pipeline ([efficiency](../efficiency.md)); a role-specific Exec cap is a separate item.
- Rewriting history that was already sent. Cache rule C1 of
  [token-efficiency](token-efficiency.md#prompt-cache-preservation-rules-binding-for-every-stage)
  holds: the digest is built before the result is pushed.
- Digests for `browser` children, or for a free-prompt child of a non-orchestrator parent. Their
  output has no `SAENGHARNESS_REPORT`, so they keep the full text.
- Changing the report schema or the attestation checks themselves.

## Design

### D1. Result digest (`task_output` and foreground `agent` of a role child)
- Where: `tools/background.rs` `Task::agent_report`, the `Output::Text` arm, and the foreground
  `agent` result path in `tools/agents.rs`. Both build the same digest through one function,
  `brief::result_digest(text, attestation, record) -> Option<String>`.
- Applies only when the parent role is `orchestrator`, the child is a role child (has a
  `BriefRecord`), and the text holds a parseable `SAENGHARNESS_REPORT` line. Otherwise the full text
  is kept, as today.
- Digest layout (JSON field `result`, plain text):
  ```
  Report D1/R2 (coder): status done; verdict -
  acceptance: D1-A1 met E4; D1-A2 met E4,E9; D1-A3 NOT met (no evidence)
  defects: -            (reviewer: each as `id where: what`, clipped 160)
  blocked: -            (the routed Blocked: lines, unchanged)
  notes: <report.notes, clipped 300>
  summary: <first paragraph of the prose before the report, clipped 300>
  full text: agents/<name>/result-R2.md (notebook view agent=<name> shows it)
  ```
- The full text goes to `<session>/agents/<name>/result-R<seq>.md`, written once and never
  overwritten.
- `attestation` field: the first line unchanged (status, verdict, diff counts, `claims: n/m`).
  Then the mismatch lines, capped at 10 plus `(+n more)` through `common::text::cap_list`
  ([item 8](../llm-feedback-triage.md)). Then the evidence entries in their D2 form.
- Kill switch: config key `[orchestrator] result_digest` (default `true`), set by the bot as env
  `SAENGHARNESS_RESULT_DIGEST`, with its default in `config.example.toml` per AGENTS.md.

### D2. One-line evidence entries in the attestation
- `brief::evidence_label` (`brief.rs:1416`) renders `E4 \`<command>\` exit 0` with the whole
  command. New form: `E4 exit 0 \`<first line of the command, clipped 100>\``, plus ` +<n> lines`
  when the command had more lines. `Evidence.last_line` (item 12) follows when it is not empty,
  clipped 100.
- The change is for every caller of the attestation, the reviewer included. A reviewer re-runs its
  own commands, so it never relies on the quoted text.

### D3. The notebook holds what the next step needs
- `notebook verdict accept` records on the item the accepting reviewer's evidence ids and the
  branch head sha, as an automatic note (`accepted: E2,E5 @ 5b68f3f5`). Without this, the
  orchestrator has to keep the reviewer result in context for the final report.
- `notebook view agent=<name>` returns the latest `result-R<n>.md` path and its digest. A new
  optional `full: true` returns the file text, so the orchestrator never needs to read a path
  outside the project.

### D4. Telemetry
- INFO `op=orchestrator.result_digest agent=<name> report=R<n> raw=<chars> sent=<chars>
  file=<path>`. WARN when the full text cannot be written: the digest is skipped and the full text
  is returned (fail open).

## Implementation plan
1. W1, one coder, `harness` only:
   - Code:
     - `crates/harness/src/brief.rs`: `result_digest`, `evidence_label` one-line form.
     - `crates/harness/src/tools/background.rs`: digest in `agent_report`.
     - `crates/harness/src/tools/agents.rs`: digest on the foreground path.
     - `crates/harness/src/tools/notebook.rs`: accept note, `view agent` with `full`.
   - Config: `crates/common/src/config/keys.rs` plus `config.example.toml` (`result_digest`), and
     the bot env wiring in `crates/bot/src/harness.rs`.
   - Docs: `docs/orchestrator.md` (Brief and report, Notebook), `docs/harness.md`.
   - Tests (`harness --test all`):
     - `brief::a_report_result_becomes_a_digest_and_the_full_text_is_kept`
     - `brief::an_evidence_entry_is_one_line_with_the_line_count`
     - `brief::a_result_without_a_report_line_is_kept_whole`
     - `agent_loop::an_orchestrator_task_output_carries_the_digest`
     - `notebook::accept_notes_the_reviewer_evidence_and_head`
     - `notebook::view_agent_full_returns_the_stored_result`
     - `common` config test that `result_digest` defaults on.
2. W2, the orchestrator itself (docs only): `assets/skills/role-orchestrator/SKILL.md` Evidence
   section: "a digest is the result; read `notebook view agent full` only when a defect needs the
   child's own words".
3. Measure: rerun the `main.json` tally after one orchestrated task on the new build. Target:
   `task_output` share under 10 % of tool-result chars. Record the numbers in the triage item.

## Verification
- `cargo test -p harness --test all brief::`
- `cargo test -p harness --test all agent_loop`
- `cargo test -p harness --test all notebook`
- `cargo test -p common --test all config`
- `cargo xtask check-config`

## Risks
- A digest that drops a fact the orchestrator needed costs one `notebook view full` call. The
  acceptance and defect lines are kept whole, apart from clipping, for that reason.
- Reviewer-side text clipping can hide a long defect `what`. The clip is 160 chars, and the full
  text stays one call away.
- Side note, found while measuring: R7 read `>=0` inside a python heredoc body as a redirect, and
  the orchestrator took a strike. This is not in this design's scope; it is recorded in the triage
  doc.

## Open questions (owner)
- Q1: should the digest be on by default (`result_digest = true`), or off until measured?
- Q2: D3 adds `full: true` to `notebook view`. Is one more optional field acceptable, given the
  minimal-schema preference? The alternative is reading the stored file through `read_files`, which
  needs the session dir readable by the orchestrator.

## As-built: shorter orchestrator attestation (W1)
- Measured after the digest: the `attestation` field (1.1-1.4K chars) was the bulk of `task_output`.
- `Attestation::render_short` (same code as `render`, `short` flag) omits `symbols (codegraph): ...`
  and renders each verified id from `Attestation.verified_short` (`evidence_short`):
  `<id> exit <n>: <last line clipped 80> (verified)`, no last line: `<id> exit <n> (verified)`.
  FABRICATED, citation and not-checked entries are unchanged. Structured, not parsed from text, so a
  command holding backticks or `; ` cannot be split.
- `brief::child_end_both` returns `(full, short)`; `short` = `render_short` through
  `short_attestation` (mismatch cap). `child_end` returns the full block as before.
  `background.rs` stores both (`Task.attestation`, `Task.attestation_short`) and shows the short
  one only when the digest applies.
- Test: `harness/brief::the_orchestrator_copy_drops_symbols_and_command_text`.
