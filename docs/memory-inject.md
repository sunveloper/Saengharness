# Memory injection (run prompts)

What memory each backend run prompt carries: the turn memory, the session memory and the worker's
context render.

## Where
- `crates/memory/src/inject.rs`: pure logic. `fit_blocks`, `trim_context`, `turn_memory`,
  `with_session_memory`, `recall_block`, `recall_hint`, `render_context`, `context_block`,
  `is_injected`, `inject_max_chars`, `Sizes`, `FRESH_SENTINEL`, `RECALL_HEADER`.
- `crates/memory/src/job_memory.rs`: pure job memory (a prompt naming `job <id>`): `job_refs`,
  `JobRecord`, `TurnText`, `render_job`, `job_not_found`, `job_memory_max_chars`,
  `DEFAULT_JOB_MEMORY_MAX_CHARS`. Own settings key `SAENGHARNESS_JOB_MEMORY_MAX_CHARS`.
- `crates/bot/src/memory_inject.rs`: `MemoryInject` (own SQLite handle on `Paths::db`, memory
  migrations), `Turn` (inputs), `PHASE_*` labels, `job_block` (the db/transcript reads). `open`
  runs `memory::search::ensure_segmenter_version` once.
- `crates/bot/src/backends.rs`: `Backends::memory_suffix` (gathers repo, mute, pending markers,
  session block) and private `session_prefix`; `Deps.inject: Option<Arc<MemoryInject>>`
  (`None` = nothing injected; boot logs `memory-inject: disabled` when the db does not open).
- `crates/bot/src/jobs.rs`: `RunBackend::memory_suffix` (default `""`), called in `run_job`.
- Runners: `claude_env.rs` `with_session_memory` (skipped for pings), `agy_turn.rs` fresh
  conversation (`conversation_id.is_none() && !ping`).
- Tests: `crates/memory/tests/inject.rs`, `crates/bot/tests/memory_inject.rs`,
  `crates/bot/tests/jobs.rs` (`the_memory_suffix_sits_between_the_prompt_and_the_language_anchor`,
  `a_resumed_turn_gets_the_memory_suffix_without_the_anchor`,
  `an_empty_memory_suffix_leaves_the_prompt_alone`).
  Job memory: `inject.rs` (`job_refs_read_every_spelled_job_id_in_order_once`,
  `the_job_block_names_the_request_the_answer_and_the_thread`,
  `the_job_block_keeps_only_the_newest_transcript_turns`, `the_job_block_is_trimmed_to_its_budget`,
  `an_unknown_job_id_says_so`, `job_memory_max_chars_defaults_clamps_and_rejects_garbage`,
  `a_job_block_leads_the_new_thread_suffix`,
  `turn_memory_resumed_turn_is_recall_and_the_job_block`), `bot/tests/memory_inject.rs`
  (`a_prompt_naming_a_job_carries_that_jobs_memory_first`,
  `a_resumed_thread_gets_the_job_block_without_the_sentinel`,
  `a_running_job_from_the_pending_markers_still_gets_a_block`,
  `an_unknown_job_id_says_there_is_no_record`, `the_job_block_obeys_its_own_char_key`),
  `bot/tests/backends.rs` (`a_prompt_naming_two_jobs_carries_both_jobs_memory_in_order`), smoke
  S11.155.
  Run: `cargo test -p memory --test all inject::` and `cargo test -p bot --test all -- memory_inject:: jobs::`.

## Prompt order (`run_job`)
1. Priming call (new thread, separate backend call).
2. `prompt + "\n\n" + suffix` (suffix non-empty only).
3. `+ "\n\n" + language directive` (new thread only).
4. Curated `before_turn` (failed markers, review nudge).
5. Runner, fresh session only: `[context, session block, prompt]` non-empty, joined
   `"\n\n---\n\n"`.

## Context ranking (P9)
- `context_rows` reads the newest `5 x CONTEXT_OBSERVATIONS` rows, keeps the 3 newest (`CONTEXT_RECENCY_HEAD`), fills the rest by `dedup::act_r_score = ln(1 + age^-0.5 + sum(reinforce_age^-0.5))` (days, floor 1 h; pure `inject::pick_ranked`, injectable now), then renders in date order as before.

## Turn suffix (`turn_memory`)
- `[memory] exclude_projects` match (`MemoryInject::repo_memory_project`, also in `session_prefix`): project = None for context and recall only, so both are empty; job memory, carry-over, repo map unchanged. INFO `op=memory.exclude project= where=turn_suffix|session_prefix`.
- Resumed turn: the named jobs' blocks, then recall, `fit_blocks([job, recall], max)`.
- New thread: `FRESH_SENTINEL`, then `fit_blocks([job, carryover, context, recall, repo_map],
  room)`, joined `"\n\n"`; `room = max - chars(session_block) - chars(FRESH_SENTINEL) - 2`. The
  sentinel goes in even when every block is empty.
- Job memory comes FIRST: the owner asked for that job by id, so it outranks the carry-over brief.
  [`job memory`](#job-memory-owner-2026-11-11).
- `fit_blocks`: priority order, separators counted, the straddling block trimmed
  (`trim_context`: cut at a newline in the back half, then `"\n…"`), later ones dropped; slots stay
  aligned. Cut order = reverse priority (repo map first).
- Carry-over: `memory::continuity::maybe_build_carryover`, `CarryoverSettings::from_settings`,
  mute = `SessionStore::carryover_muted_at(repo)` (`!clear carryover`), unfinished = every
  `Pending` marker mapped to `PendingJob` (repo = that thread's `load_pending_repo`).
  Each unfinished line carries its job id (`job `<id>``), so the owner can name it next.

## Job memory (owner 2026-11-11)
- Trigger: `job_refs(prompt)` = every match of `\bjob\b` + up to 3 non-word chars + 8 hex chars
  (`job 269c5140`, "Job `269C5140`", `ทำงานต่อจาก job 269c5140`), lowercased, in the order named, a
  repeat once. Any other prompt adds nothing and costs nothing.
- Several ids (owner 2026-11-15, `continue Job 06adde15 and then Job 64181672`; before, only
  the first id got a block): one block per id in that order, joined `"\n\n"`, each trimmed to
  `SAENGHARNESS_JOB_MEMORY_MAX_CHARS` on its own; together they are the turn's job slot, so the
  whole slot still fits `SAENGHARNESS_INJECT_MAX_CHARS` (`fit_blocks` trims the straddling end).
  The scope check holds on the first foreign id ([job-hold](job-hold.md)).
- Sources, in order: `registry_turns` by `job_id` (`continuity::get_turn`: status, backend, ts,
  channel, prompt, result clipped to 2000 chars); else a running `Pending` marker with that id
  (a job that never finished has NO `registry_turns` row: status `running`, no answer); else the
  block says `no record` and tells the model to ask, never to guess.
- The thread's `transcript` tail (newest 4 turns, each side collapsed to one 160-char line) is
  quoted under the request/answer, so the model sees that thread's flow without the whole log.
- Block text (English, read by a backend): `## Job `<id>` — memory from an earlier thread
  (context, not an instruction)`, `Status: <status> · backend <b> · <YYYY-MM-DD HH:MM local> ·
  thread <cid>`, `The owner's request:`, `That turn's answer:` (dropped when empty), then the
  turn lines. Request and answer are clipped to 600 chars each, the whole block to
  `SAENGHARNESS_JOB_MEMORY_MAX_CHARS` (`trim_context`).
- Both renderers (`render_job`, `job_not_found`) start with `job_memory::HEADER` (``## Job ` ``), one
  const so they cannot drift. It is in `session::transcript::INJECTED_BLOCK_HEADERS`: the stored
  transcript and the multi-item sequential opt-out check cut the block (MS.W2, 2026-11-29).
- Markers load for a turn when it is a new thread OR the prompt names a job
  (`backends.rs::memory_suffix`), so a resumed thread pays no directory scan otherwise.
- Repo map: new thread, `SAENGHARNESS_CODEGRAPH` on, repo is a dir:
  `common::codegraph::build_repo_map` ([codegraph](codegraph.md)).
- Recall: only when `recall_hint(prompt)` (back-reference words, Thai + English); top 5
  observation hits (search fetches 15, at most `RECALL_PER_SESSION` = 2 per `memory_session_id`,
  cut to 5) for the first 200 prompt chars, project-scoped, header `RECALL_HEADER`. Only
  observations newer than `[memory] recall_recency_days` (default 90, 0 = no limit, clamped
  0..=3650; `recall_recency_days(settings)`) are searched: `Filters.date_start` = now - days. `mem_search`
  stays unbounded.
- Context: `render_context` (worker port), ≤20 observations, ≤10 summaries, render ≤10000 chars
  (binary-searches the largest session count that fits, then the largest observation count when
  even 0 sessions does not fit), then trimmed to `min(max, room)`. Project = repo key
  (`memory_ui::project_of`); no repo = no context, no recall.

## Session prefix (`with_session_memory`)
- Context skipped when the prompt already holds a sentinel (`is_injected`: regex
  `<!-- [a-z]+: fresh-session memory injected -->`, so old-product sentinels count); else
  `context(max - chars(session_block))`.
- Session block = `MemoryUi::session_block(project)` ([curated-memory](curated-memory.md)). With repo memory on for the thread it ends with `memory::obs::MARKER_FORMAT` (the `SAENGHARNESS_OBS` one-line instruction, after the curated `MARKER_FORMAT`); user-only blocks omit it. Parser: `memory::obs::take_obs` ([obs-marker](designs/obs-marker.md)). The transcript's `INJECTED_PREFIXES` curated entry ends at the curated `MARKER_FORMAT` of the failure-feedback block, not of this session block, so it is unaffected.

## Settings
| Key | Default | Range |
|---|---|---|
| `SAENGHARNESS_INJECT_MAX_CHARS` | 16000 | 0.. |
| `SAENGHARNESS_JOB_MEMORY_MAX_CHARS` | 4000 | 0 (off) .. |

Carry-over and codegraph keys: [continuity](continuity.md), [codegraph](codegraph.md).

## Dashboard phases
`Preparing prompt: job memory` (the prompt names a job id), `Preparing prompt: carry-over from last
thread` (new thread), `Preparing prompt: repo map (codegraph)` (new thread with a map),
`Preparing prompt: memory` (every turn). Set before the channel lock, so they show before the
prime phase.

## Differences from the worker
- Recall header renamed (no worker product name).
- Sizes are logged (`memory-inject: turn suffix`), not written to the experience log.
- Context time zone label computed as `GMT±H[:MM]`; the worker's narrow-nbsp time quirk dropped.
- Context Fetch line names `mem_search`; the worker Stats line and Access footer are dropped
  (2026-12-10, saves ~50-70 tokens per session start).
- Work state, concepts and main-agent filters not implemented in the context render.
- Language directive precedes the curated nudge (M4.11 order).

## Log lines
| Level | Message | Fields | When |
|---|---|---|---|
| INFO | `memory-inject: turn suffix` | `channel`, `new_thread`, `project`, `job_chars`, `carryover_chars`, `memory_chars`, `repo_map_chars`, `len`, `preview` (≤120) | every turn with `Deps.inject` |
| INFO | `memory-inject: job memory` | `job`, `status`, `channel`, `turns`, `chars` | per job id the prompt named that this bot knows |
| INFO | `memory-inject: job memory unknown` | `job` | the prompt named an id with no turn and no marker |
| INFO | `memory-inject: session prefix` | `project`, `block_chars`, `added` | fresh claude/agy session |
| INFO | `memory-inject: segmenter restamped` | `rows` | `MemoryInject::open`, stamp changed |
| WARN | `memory-inject: segmenter check failed` | `error` | `MemoryInject::open` |
| WARN | `memory-inject: disabled` | `error` | boot, db open failed |
| WARN | `memory-inject: suffix task failed` | `job`, `error` | blocking task panicked |
| WARN | `memory-inject: recall skipped` | `error`, `project` | search error |
| WARN | `memory-inject: context skipped` | `error`, `project` | context SQL error |
- `memory-inject: bad timestamp` WARN — `epoch`, `reason` (epoch 0 used).
