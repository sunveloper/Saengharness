# learning
`bot::learning` (`crates/bot/src/learning.rs`): experience turns become skill drafts at `<data>/skills/<name>/SKILL.md` (`status: draft`); the owner reviews (`!skill judge`), promotes (`!skill approve`) or drops (`!skill reject`). Skills loader/pins: [skills](skills.md). 👍/👎: [feedback](feedback.md) writes `experience.verified`, learning reads it (ROADMAP §5.4). Experience rows: [experience](experience.md).

## Wiring
- `lifecycle/wiring.rs`: own bot.db conn (`memory::MIGRATIONS` + `bot::MIGRATIONS`; open failure = WARN `learning: disabled`, no `!learn`, no auto), `BackendTeacher::new(sessions)` -> `Learning::new(<data>/skills, conn, teacher)` -> `Skills::set_learning` + `Backends::with_learning`; `teacher.attach(Weak<Backends>)` after the runner Arc exists.
- `!learn` routed in `dispatch/commands.rs` only when `Skills::learning()` is set (`Dispatcher::learn`, `dispatch/skill_host.rs`); `!skill judge|approve|reject` arms in `skills::command`.
- `bg:auto-learning`: `jobs.rs` settle closure, right after `feed.after_turn` writes the experience row, spawns `learning::after_turn(learning, out, channel, error)`; notices go to that turn's channel, chunked (`out::chunk_text`, 1900), never truncated.
- Teacher/judge runs: `RunBackend::run(backend, prompt, LEARNING_CHANNEL=999, "learning")`, off the runtime (`spawn_blocking`). Judge arms a fresh session first (`SessionStore::arm_force_new(999)`).
- Table `learned_clusters(signature PK, skill, ts, tokens)` (`learning::SCHEMA` in `bot::MIGRATIONS`). Signatures: failure `{backend}|{key}`, success `success|{backend}|{key}`, v2 `improve|{name}|v{version}`.

## Rules (constants, not settings)
- Verdict = the row's `verified` (owner 👍/👎, else the verify gate's; one source since 2026-11-23, was a `feedback_by_job` overlay that saw owner marks only, so a gate red/green now counts too).
- Failure cluster: `is_failure(&Record)` (`verified` false = yes, true = no, else status `error` or `error_flags.is_error`), 7 days, same backend + `cluster_key(result)` (lowercase, digits `#`, whitespace squashed, 140 chars), ≥ 3 turns.
- Success cluster: `is_success(&Record)` (`verified` true = yes, false = no, else `done` and not `is_error`), 7 days, last 400, `task_tokens` (≥ 2 tokens, Thai + English stopwords) joins the first seed with Jaccard ≥ 0.5, ≥ 3 turns; already learned = same signature or a stored `success|` row with token Jaccard ≥ 0.5.
- v2: non-draft data-dir skill (embedded skipped) with ≥ 10 turns in 30 days and error rate ≥ 0.4 -> draft `{orig}-v{n+1}` with `replaces: orig`, `version: n+1`; once per original version. Reads `active_skills` on experience rows: since 2026-11-23 (ROADMAP §4, owner gate A) `Jobs::run_job` fills `ThreadState.active_skills` from `RunBackend::active_skills` (`Backends::with_skills`, wired in `lifecycle::wiring` next to `with_learning`; = `Skills::active(channel)`, the `!skill` pins) and `memory_feed::after_turn` writes it to `experience` and `registry_turns`. A thread with no pins writes `[]`; a backend with no skill store writes NULL. Tests `jobs::a_finished_job_records_the_threads_pinned_skills`, `memory_feed::the_threads_active_skills_reach_the_experience_row`; smoke S7.9.
- Per trigger ≤ 2 teacher runs; samples = last 5 turns, untruncated. Error turn: failure pass then v2 pass; done turn: success pass. One auto pass at a time (`tokio::sync::Mutex`).
- Rate limit (one in-memory map per process, a blocked call keeps the old stamp): `!learn` 600 s per channel, auto failure 3600 s per cluster channel, auto success 7200 s, judge 600 s global (key 999).
- Draft names: front matter `name:` if valid, else `slug(topic or key)` (first 4 `[a-z0-9]+` words, else `learned`); `unique_name` appends `-2`, `-3` (data dir or embedded taken). `write_draft` sets `status: draft`, `source` (`experience` / `experience-success`), `cluster`, `test_cases` (JSON list of up to 5 prompts, 200 chars, deduped), atomic temp + rename.

## Commands
- `!learn <topic>`: last 8 experience turns whose prompt+result contain the topic (case-insensitive). None -> "ยังไม่มีประสบการณ์..." (no rate limit spent). Then rate limit, ⏳ line, topic prompt on the thread's backend (each turn labelled succeeded/failed by `is_failure`; every teacher prompt is English since 2026-10-31, [prompts to backends](i18n.md#prompts-to-backends)), 📝 reply naming the draft. Teacher error -> "❌ backend สอนเขียน skill ไม่สำเร็จ".
- `!skill judge <draft>`: drafts with `test_cases:` only; ⏳ line, then `{✅|⚠️|❌} VERDICT: pass|revise|reject — reason` + "approve yourself" line. Writes `judge:` + `judged_at:` to the file, never `status:`. Unparseable answer = `revise`, never `pass`.
- `!skill approve <draft>`: `status: active`. With `replaces: <orig>` and that dir present: rename orig -> `.{orig}.bak`, draft -> orig, backup removed; rollback on failure.
- `!skill reject <draft>`: deletes the draft dir; active skills refused.

## Log lines (grep `learning:`; exact message text)
- `!learn`: INFO `learning: !learn` then `!learn found no experience` / `!learn rate-limited` / `teacher run` (backend, prompt len) then `draft written` (name, source, cases).
- Auto: INFO `auto scan` then `teaching a cluster` (signature, count), `draft written`, `cluster marked learned`, `notice posted`; `drafting an improved skill` / `v2 already drafted` for v2. WARN `auto skipped, rate-limited`.
- Judge: INFO `judge run` (name, cases), `judge verdict`; WARN `judge rate-limited`, `judge refused, not a draft`, `judge got no answer`, `judge skipped, learning not wired`.
- Owner actions: INFO `draft approved`, `v2 approved, original replaced`, `draft rejected`.
- WARN: `teacher failed` (answer head), `teacher skipped, no backend runner`, `draft refused, invalid name`, `notice not sent`, `disabled` (wiring, bot.db not opened).
- WARN `learning: test cases not serialised` (name, error; test cases dropped from the draft).
- ERROR: `draft not written`, `cluster not marked`, `approve not written`, `draft not removed`, `v2 swap failed, original kept`, `swap rollback failed, original is in the backup dir`, `swap backup not removed`, `v2 draft not tagged`, `judge verdict not saved`, `experience not loaded`, `learned_clusters not read`, `scan failed`.
- Level is the code's call (`tracing::info!/warn!/error!`); grep the message, not the level, when in doubt.

## Tests
- `crates/bot/tests/learning.rs` (40, fake teacher; `the_rows_verified_is_the_one_verdict_learning_reads`: gate red, owner 👍, clear restores the red; smoke S11.234): `cargo test -p bot --test all learning::`.
- Smokes `tests/smoke_learning.rs` (real DeepSeek harness + Discord test channel, serialized on one lock): S7.3 `judge_posts_a_verdict_line_in_the_test_channel`, S7.4 `learn_writes_a_real_draft_in_a_temp_data_dir`. Run: `cargo test --test all smoke_learning:: -- --ignored --nocapture`.
- Unverified live: `bg:auto-learning` from a real job (fake-teacher tests only), the v2 swap on a real skill dir in the running bot, a real v2 teacher draft (S7.9 2026-11-23 stopped at the DeepSeek teacher: account out of credit). Open: S7.9 stays unticked in [smoke-checks](smoke-checks.md); rerun once DeepSeek has credit.
