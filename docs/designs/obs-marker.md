# Same-turn `SAENGHARNESS_OBS` marker (token-free native memory capture)

Status: implemented 2026-12-10 (W1 9780eea, W2 6c06e91, W3 34f2ac0; drift review pass). Owner order: replace the native observer LLM call with a marker the
working model writes in the same turn; capture into the native store. Marker idea reused from the
rejected [claude-mem-mcp](claude-mem-mcp.md#same-turn-summary-marker-revision-3) design (revision 3).

## Goals
- No LLM call for repo memory capture: no observer chain, no `observe`/`summarize` queue rows.
- The working model ends a turn that did real work with one `SAENGHARNESS_OBS` line; the bot
  parses it, strips it from the Discord post and stores one observation per turn in the native
  store (`crates/memory/src/store.rs`).
- Missing or invalid marker: a deterministic raw record from data the bot already has.
- Every backend at once (the marker is reply text, no per-backend wiring).
- Search, context index, `mem_search`, `outline`/`unfold`, curated memory, experience and
  continuity unchanged.

## Non-Goals
- Per-tool-call observations (today up to `OBSERVATIONS_PER_TURN` = 40 observer calls per turn):
  dropped, one observation per turn.
- LLM-written session summaries: replaced by the marker summary.
- Migration of old observations: they stay in the DB and stay searchable; nothing rewritten.
- Marker from sub-agents (harness children answer their parent, not a job).

## Today (what is replaced)
- `memory_feed::Feed::after_turn` (`crates/bot/src/memory_feed.rs:94`) records experience +
  continuity, then `Queue::enqueue_turn` (`crates/memory/src/queue.rs:228`): one `user_prompts`
  row, one `observe` row per trace tool call (last 40) and one `summarize` row.
- `Queue::worker` x `CONCURRENCY` 2 (`memory_feed::loops`) runs each row through
  `memory::observer::Observer` (`observer/{chain,claude,http,prompts,parse,classify,mode}.rs`,
  links built in `lifecycle/wiring.rs:877-916`, billed to the new-thread Claude account):
  `observe` stores observations + a `tool_uses` row, `summarize` stores a `summaries` row.
- Config `[memory] llm_timeout_ms`, `observer_max_output_tokens` (`config.example.toml`).

## Marker
- Format (one line, English JSON):
  `SAENGHARNESS_OBS {"title": "<= 80 chars", "type": "bugfix|feature|refactor|change|discovery|decision", "summary": "<= 400 chars", "facts": ["<= 5 short facts"], "files": ["paths"]}`.
- Instruction: one constant `memory::obs::MARKER_FORMAT` ("End a turn that changed or learned
  something with one line: SAENGHARNESS_OBS {...}; skip it on a turn that only chats or reads."),
  pushed in `CuratedContext::session_block` (`crates/memory/src/curated.rs:1222`) right after the
  curated `MARKER_FORMAT`, only when repo memory is on for the thread (`repo_on`). English only
  (backend prompt rule). Cost: about 100 input tokens per session (cached prefix) + 80-150 output
  tokens per working turn.
- Parser: new `crates/memory/src/obs.rs` reusing `curated::{take_markers, json_object_after,
  MarkerAt}` (same strip-and-parse as `SAENGHARNESS_MEMORY`). `take_obs(text) -> (clean, Obs)`
  with `enum Obs { Valid(ObsFields), Invalid(String /*reason*/), Missing }`. Validation: `title`
  and `summary` required and non-empty; `type` outside the list becomes `change`; over-long fields
  cut to the caps (chars, not bytes); `facts` kept to 5, `files` to 20; the last marker line wins
  when there are several. `<private>` spans stripped with `store::privacy::strip_tags`.
- Strip: `jobs.rs` turn end (next to the `SAENGHARNESS_MEMORY` hook, `jobs.rs:2963`) calls
  `take_obs` on non-error results before the reply is posted and before `FinishedTurn` is built;
  the clean text is what Discord, the stored final answer and the transcript see. Tag form
  (`<SAENGHARNESS_OBS>`) and marker-only replies already work: `curated::untag_markers` and
  `harness.rs::marker_only` match any `SAENGHARNESS_*` name; only the `marker_only` doc comment
  gains the name.

## Capture
- `FinishedTurn` gains `obs: Obs`. `Feed::after_turn` keeps experience, continuity and feature
  usage; replaces `enqueue_turn` with `memory::obs::record_turn(conn, &TurnRecord)`, one
  transaction, no queue:
  - `store::create_session_in` + `insert_user_prompt_in` (as `enqueue_turn` does today, same
    `memory_session_id(channel, project)` and `prompt_number`).
  - `Obs::Valid`: one observation `{obs_type: type, title, subtitle: None, narrative: summary,
    facts, files_modified: files, files_read: read paths from the trace, prompt_number}`, plus one
    `summaries` row `{request: prompt (cap 300), completed: summary, files_read, files_edited}` so
    `inject::render_context` keeps listing sessions.
  - `Obs::Missing | Invalid` and the turn ran at least one tool: raw record = one observation
    `{obs_type: "change", title: first prompt line (80 chars), narrative: prompt (trimmed) + "Tools:
    name xN, ..." + final answer cut to keys::MEMORY_TURN_TEXT_CHARS (default 1500) + outcome
    done|error, files_read/files_modified from the trace}`; no summary row.
  - No tool calls and no marker: nothing stored (chat-only turn).
  - Trace paths: new `experience::trace::touched_paths(&[ToolCall]) -> (read, modified)` (input
    keys `path`, `file_path`, `paths`; write tools = `write_file`, `str_replace`, `Edit`, `Write`,
    `MultiEdit`, `NotebookEdit`), normalized with `store::normalize_path`.
  - `tool_uses` rows: one per trace call (no observation link), so `get_tool_uses`-style lookups
    and `lookup.rs` keep their data.
- Logs: INFO `op=memory.obs marker=valid|invalid|missing|skipped reason= job= session= obs_id=`;
  ERROR `op=memory.obs.record job= session= err=` on a failed transaction (turn not affected,
  nothing retried).
- `Feed::end_channel`: marks the channel's active sessions `completed` directly (today an `End`
  queue row).

## Removal
- `crates/memory/src/observer.rs` + `observer/*`, `queue.rs` (the `with` DB access moves to a
  plain `Db` handle in `Feed`), `memory_feed::loops` observer workers (consolidate + trace prune
  loops stay), observer wiring in `lifecycle/wiring.rs:284-290, 877-916`.
- New migration: `DROP TABLE IF EXISTS memory_queue` (pending rows have no worker any more).
- Keys `[memory] llm_timeout_ms`, `observer_max_output_tokens` and their `keys::` entries; add
  `[memory] turn_text_chars = 1500`.
- Tests of removed code: `crates/memory/tests/{observer_*,queue}.rs`.
- `docs/third-party-notices.md` claude-mem "Used in": drop the observer and queue files.
- Docs: `docs/observer.md` deleted; `memory-feed.md`, `memory-store.md`, `memory-inject.md`,
  `prompt-injections.md`, `config.md` updated; README row; `AGENTS.md` memory rule names the marker.

## Risks
- Models skip the marker: the raw record still captures every working turn; the INFO
  `marker=missing` rate shows it.
- Quality: one self-written summary per turn instead of observer narratives per tool call.
- A model that prints the marker mid-reply: only whole lines starting with the marker are taken
  (`take_markers` rule); the rest stays prose.

## Implementation plan
1. W1 parser + instruction (memory crate): `crates/memory/src/obs.rs` (`Obs`, `take_obs`,
   `MARKER_FORMAT`), export in `lib.rs`, push in `curated.rs::session_block`; tests
   `crates/memory/tests/obs.rs` (registered in `tests/all.rs`): valid, missing, invalid JSON,
   missing title, unknown type, over-long fields cut, several lines (last wins), `<private>`
   stripped, prose naming the marker not taken; `curated.rs` test: session block carries the
   format only with repo memory on.
2. W2 capture: `obs::record_turn` + `trace::touched_paths`; `memory_feed.rs` (`FinishedTurn.obs`,
   `after_turn`, `end_channel`), `jobs.rs` strip + pass, `harness.rs` doc comment,
   `keys::MEMORY_TURN_TEXT_CHARS` + `config.example.toml`; tests `crates/memory/tests/obs.rs`
   (record: valid marker = observation + summary row; missing with tools = raw record; chat-only =
   nothing; paths from trace), `crates/bot/tests/memory_feed.rs` (after_turn stores one
   observation, queue untouched), `crates/bot/tests/jobs.rs` (marker line not in the posted text).
3. W3 removal: files, wiring, keys, migration, tests and docs under Removal.

## Follow-ups (2026-12-10, after implementation)
- Done: `op=memory.obs` / `op=memory.obs.record` logs carry `backend=` and `model=` (`-` when empty), so the `marker=missing` rate reads per model (bd919c6).
- Weak model that never writes the marker: already covered by the raw record (tool turns) and nothing stored for chat-only turns; loss = no self-written title/summary and no `summaries` row.
- Deferred until the per-model `marker=missing` rate is measured from bot logs:
  - Better raw record: title from the final answer's first sentence; a raw `summaries` row so `inject::render_context` lists the turn (cost: low-quality text eats the inject budget).
  - Per-profile switch to skip the OBS instruction for models that ignore it (saves ~100 input tokens per session).
  - Lenient parser: marker inside a code fence or indented, misspelled field names.
- Rejected: an extra turn asking the model for the marker (tokens, latency); a cheap LLM to summarize (reintroduces the observer this design removed).
- Open: `cargo xtask test --all` for the milestone (owner deferred 2026-12-10; TODO OM.3).

## Verification
- `cargo test -p memory --test all obs`
- `cargo test -p memory --test all curated`
- `cargo test -p bot --test all memory_feed`
- `cargo test -p bot --test all jobs::`
- `cargo test -p memory --test all migrations`
- `cargo xtask check-config`
- `cargo xtask test --all` once at the end (milestone rule).
- Manual (owner, optional): a working turn in a repo thread; the Discord post has no marker line;
  `mem_search` finds the turn's title; the bot log shows `op=memory.obs marker=valid` and no
  observer call.
