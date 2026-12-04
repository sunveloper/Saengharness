# feedback

- Where: `crates/bot/src/feedback.rs`. Owner 👍/👎 reaction on a job answer sets that job's `experience` rows `verified` ([experience](experience.md)); silent, no reply.
- Tests: `crates/bot/tests/feedback.rs` (20: store, emoji, owner filter, clear/restore, gateway parse, intents, `handle_reaction` on a real `Feed`); delivery wiring `crates/bot/tests/jobs.rs::a_delivered_answer_maps_every_chunk_id_to_the_job`. Smoke: `tests/smoke_feedback.rs` (S7.8, [smoke-checks](smoke-checks.md#m7)).
- No setting. Off when the memory feed is off (`Jobs::feed()` `None`).

## Store (bot.db, `feedback::SCHEMA` in `bot::MIGRATIONS`)
- `reply_messages(message_id PK, job_id, channel_id, ts)`, index on `job_id`. One row per sent answer chunk (header chunk included, progress card never: it is deleted). Outbox-redelivered chunks are not mapped.
- `owner_feedback(job_id PK, value 'up'|'down'|NULL, prior_verified, feedback_at)`. `prior_verified` = the verdict the first mark replaced (verify gate's, from the newest experience row); a clear (`value` NULL) restores it.
- Written through the memory feed connection (`feed.queue().with`), same file as `experience`; `Feed::open` gets `[memory::MIGRATIONS, crate::MIGRATIONS]` (`lifecycle/wiring.rs::open_feed`).

## Flow
1. `jobs.rs` after `send_job_result`: `record_reply_ids` -> `record_reply_messages(job, channel, delivery.ids)`.
2. `Feed::after_turn` (after `record_experience`): `reapply(job)` — a verdict given before the row landed (verify gate settles late) wins; the new row's verdict becomes `prior_verified`.
3. Gateway: `lifecycle::wanted_events()` holds `REACTION_ADD | REACTION_REMOVE`; `intents()` already has the reaction intents. `Bot::handle` -> `Reaction::from_event` (unicode emoji only) -> spawned `handle_reaction(jobs.feed(), settings.owner, reaction)` -> `spawn_blocking` `apply_reaction`.
4. `apply_reaction(conn, user, message, emoji, added, owner)`: emoji not 👍/👎 (U+FE0F + skin tones stripped) -> `None`, no log; owner unset/0 or user != owner -> INFO ignored; message not in `reply_messages` -> INFO ignored; added -> `set_feedback(Some)` -> `Outcome::Set(v)`; removed -> clears only when the current value matches -> `Outcome::Cleared`.
5. `set_feedback`: one IMMEDIATE txn; every experience row of the job gets `verified`, `confidence = confidence_for(source_type, status, verified)` (up 0.95, down 0.2), `usable_for_instruction = verified != false`.
- Every function returns its empty value on a store error (WARN), never panics. `registry_turns.verified` (continuity mirror) is not touched.

## For `!learn` (M7.5, consumed by `learning.rs`, see [learning](learning.md))
- Learning reads `experience.verified` only (ROADMAP §5.4, 2026-11-23): the one verdict source, written by `set_feedback` and `reapply` (the only `owner_feedback` writers). `current_feedback(conn, job)` for one job. Connection: `Jobs::feed()?.queue().with(..)`.

## Log lines (target `bot::feedback`)
- INFO `feedback: reply ids recorded` (job, channel, count); WARN `feedback: reply ids not recorded`.
- Reply id field is `message_id` (a `message` field hides the log text; guard `tests/log_fields.rs`).
- INFO `feedback: reaction ignored` reason `owner unset` | `not owner` | `not a job reply`; INFO `feedback: removal ignored` reason `verdict differs`.
- INFO `feedback: owner verdict set` (job, message_id, value), `feedback: owner verdict cleared`, `feedback: experience marked` (job, value up|down|cleared, rows = experience rows changed; 0 = row not landed yet, `reapply` fixes it), `feedback: owner verdict re-applied to the new row`.
- WARN `feedback: reaction skipped` reason `memory feed off`; `feedback: not stored`, `feedback: job lookup failed`, `feedback: lookup failed`, `feedback: re-apply failed` (store errors; a db opened without `bot::MIGRATIONS` logs `re-apply failed` once per turn). ERROR `feedback: reaction task failed` (blocking task panicked).
- Did a 👍 count? Grep the bot log for `feedback:`: `owner verdict set` + `experience marked` with `rows` > 0 = yes.
