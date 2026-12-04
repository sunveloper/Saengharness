# Design: llm-feedback — version + role columns, sub-agent asks, no quoting, problems only

Owner request 2026-11-27 (4 items). Feature doc: [llm-feedback](../llm-feedback.md).
Evidence: scout S1 (file:line refs below).

## Goals
1. Every `llm_feedback` row stores the app version (`crate::VERSION`, `crates/bot/src/lib.rs:199`).
2. Anvil in orchestrator mode: a feedback ask also asks every sub-agent that worked since the
   thread's previous ask; every row stores the asking agent's `role` (orchestrator included).
3. The ask (and the repair ask) no longer quotes stored rows back to the model.
4. The ask asks only for real problems hit in this task; suggestions are optional, never padded.

## Non-Goals
- No change to the card, `qualifies`, the button, `!feedback list/clear` semantics.
- No migration of old rows (new columns default `''`).
- No feedback from a child of a non-orchestrator turn (base3 children) — orchestrator mode only.
- No relay through the orchestrator model (rejected, see Design §2).

## Design
### 1. Columns (`version`, `role`)
- Two new append-only migration steps in `llm_feedback.rs`, appended at the end of
  `bot::MIGRATIONS` (`lib.rs` ~298; the shipped `SCHEMA` step stays untouched):
  `ALTER TABLE llm_feedback ADD COLUMN version TEXT NOT NULL DEFAULT ''`, same for `role`.
- `Meta` gains `role: String`; `insert` writes `crate::VERSION` and `meta.role`.
- `role` value: the agent id that answered — `orchestrator` / `scout` / `coder` / `reviewer` /
  `writer` / `browser` for an orchestrator turn and its children, `base3` for a direct Anvil turn,
  `''` for Claude / agy backends (they have no agent id).
- Dedupe becomes per `(repo, role)`: an orchestrator item no longer suppresses the same text from a
  coder.
- `Entry` / `last` / `render_list`: list line `• \`kind\` \`role\` text` (role omitted when `''`).
- `scripts/feedback_dump.py`: columns `version`, `role` in md header / JSON / `--stats`; new
  `--role` filter; `PRAGMA table_info` guard so an old db without the columns still dumps.

### 2. Sub-agent asks (orchestrator mode only)
Chosen: **bot resumes each child directly** after the orchestrator's own feedback turn.
- Rejected relay (orchestrator `send_message`s each child, relays tagged blocks): role children
  refuse a free `message` (`harness/src/tools/agents.rs:353-356`, brief guard), the role label
  would be model-typed, and the relay costs orchestrator tokens.
- Mode: `RunBackend::agent_mode(backend, channel)` (`jobs.rs` ~262/428) == orchestrator.
- Children list: `<session dir>/agents/*/agent.json` (`harness/src/tools/agents.rs:206-222`,
  `Meta.agent` = role; survives the notebook archive at handover, `orchestrator/phase.rs:187-211`).
  Asked: children whose session file mtime is newer than this thread's previous feedback ask
  (newest `ts` among this channel's rows; none = all children). Bounded: at most
  `MAX_CHILD_ASKS` = 8 newest; the rest logged as skipped.
- Each ask: `harness run --headless --session-id main --session-dir <child dir> --agent <role>
  --read-only --cwd <Meta.cwd if it still exists, else the thread repo>` with the child's
  profile/model from `agent.json` (same env as a spawn: `docs/harness.md:530-578`), prompt
  = `ASK_PROMPT` on stdin. `--read-only` always: feedback needs no edits, and a merged child's
  worktree may be gone.
- Sequential, after the orchestrator's block is recorded; each answer parsed with `record`
  (role = `Meta.agent`); `Malformed` gets no repair turn for a child (one WARN, skipped).
- Visible line: one confirmation summing all agents, e.g.
  `📝 feedback: 5 new · 23 total (orchestrator 2, coder 2, reviewer 1)`, `t!` both languages.
- Errors (spawn fail, timeout, missing session): WARN `llm-feedback: child ask failed`
  (child, role, error, next=skip); the other children still run.

### 3. No quoting
Delete `QUOTED`, `earlier_section`, `EARLIER_HEADER`; `Jobs::prompt` sends the plain ask;
`repair_prompt(reason)` drops its `earlier` parameter. Dedupe on insert stays (it is free).

### 4. Problems-only prompt (English, `ASK_PROMPT`)
> From the start of this task until now, list only real problems you actually hit with the tools
> you used or the rules you were given: a tool that failed, misbehaved or was missing, a rule that
> blocked or misled you, friction that cost you time. Do not invent items; a suggestion is optional
> and only when it fixes a problem you hit. Name nothing specific to the app or repo you work on.
> If you hit no real problem, answer `<llm_feedback>{"items":[]}</llm_feedback>`.
> Answer with one block, and nothing else inside it: `<llm_feedback>…SHAPE…</llm_feedback>`
> — at most 8 items, 800 characters each.

Kinds unchanged (`tool|rule|friction|suggestion`).

## Implementation plan (one coder, one branch: shared files `llm_feedback.rs`, `jobs.rs`, tests)
1. Items 3+4 (prompt): remove quoting, rewrite `ASK_PROMPT`, `repair_prompt(reason)`; update
   `crates/bot/tests/llm_feedback.rs` (drop the earlier-section tests, pin the new prompt
   sentences), `tests/smoke_llm_feedback.rs` (S11.210 now asserts the body has no stored item),
   `tests/smoke_feedback_stores.rs`, `prompt_notes.rs` comment.
2. Item 1+role column: migration steps, `Meta.role`, `insert` (version, role, dedupe per role),
   `Entry`/`last`/`render_list`; test: migrated db has both columns, row carries `VERSION` and role,
   same text under two roles stores twice; `scripts/feedback_dump.py` + `test_feedback_dump`.
3. Item 2: `llm_feedback::children_to_ask(session_dir, since)` (pure, tested on a temp dir: mtime
   filter, cap, bad `agent.json` skipped), child-ask seam in `jobs.rs` behind `agent_mode`
   (test with the fake runner: orchestrator mode asks 2 children with their roles, direct mode
   asks none, a failed child does not stop the next), combined confirmation line.
4. Docs in the same change: `docs/llm-feedback.md`, `docs/orchestrator.md` (feedback section
   link), `docs/smoke-checks.md` rows, README
   row only if wording changes. Smoke: new `S11.<n>` in `tests/smoke_llm_feedback.rs` — real
   `saengharness harness run` orchestrator + one child against the scripted provider, then the
   feedback ask stores rows with roles `orchestrator` and the child's role and `VERSION`.

## Verification commands
- `cargo test -p bot --test llm_feedback`
- `cargo test -p bot --test jobs feedback`
- `cargo test -p bot --test commands feedback`
- `python -m unittest test_feedback_dump` (cwd `scripts`)
- `cargo test --test all smoke_llm_feedback -- --ignored`
- `cargo xtask gate`
