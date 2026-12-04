# Job id scope: another repo's job never reaches the model unasked

Owner, 2026-11-11. A prompt may name a job id (`job 269c5140`, see
[memory-inject](memory-inject.md#job-memory-owner-2026-11-11)). A new thread on repo A must not
become a way to read repo B's work, and an id that no record knows must not be guessed at: the
run **stops before the backend**, the bot posts a ✅/❌ card, and only the ✅ sends that prompt.

- Resolver: `Backends::held_job(prompt, channel_id)` (bot, `backends.rs`). `None` = run normally.
- Several ids in one prompt (owner 2026-11-15): every id of `job_refs` is checked in the order
  named; the first foreign id without an approval is held (one card per id). Approved ids pass
  (`SessionStore::held_approved`), and the approvals are spent (`take_approval`) only when every
  id passed, so the replay after the first ✅ stops on the next foreign id instead of eating the
  first approval. Test `backends::the_job_hold_checks_every_named_id_one_card_at_a_time`.
  Edge (known): a ✅ whose replay then holds on a later id keeps its approval until a run spends
  it, so a later prompt naming only that id passes once without a card.
- Scope: [`MemoryInject::job_in_scope(id, repo_key, unfinished)`](../crates/bot/src/memory_inject.rs)
  — the id is this repo's when its `registry_turns` row's `repo_key` equals the thread's, or when a
  running job's marker points at the same folder. An id no record knows, a thread with no folder,
  and every other repo answer `false`.
- Hold: `Jobs::run_job` writes the prompt to the `job_hold` table
  ([`SessionStore::hold_job`](../crates/bot/src/session.rs)) and posts the card
  ([`job_hold::post`](../crates/bot/src/job_hold.rs)) instead of calling the backend. The job ends
  with `outcome = "held"`; no `registry_turns` row, no tokens spent, the ⏳ reaction is cleared.
- ✅: `router/clicks.rs` `job_hold` reads the kept prompt, marks it approved and replays it as a
  normal turn (`Turn`). With live progress on for the thread, the ✅ also **deletes the confirm
  card**, so the ⏳ card and the answer follow each other with nothing in between (owner
  2026-11-12). `Backends::held_job` spends the approval (`take_approval`) once, so the
  model's second mention of the same id holds again.
- Cancelling: the card carries **no** ❌ (owner 2026-11-12) — the ✖ every bot message has deletes
  it. The row stays until the next message naming the id re-writes it unapproved, or the ✅ spends
  it; a `drop` id still parses, for a card posted before the change.
- The card's custom ids are `saengharness:jobhold:<send|drop>:<channel>:<job id>`; `job_hold::parse`
  reads them back and is what the smoke asserts against the real posted card. Both halves matter:
  the router only owns an id carrying its `cards::PREFIX`, and `router::click` routes a kind it
  names — a card without either is acked and dropped in silence (owner's bug, 2026-11-11).

## What the owner sees

```
🔒 job `269c5140` ไม่ใช่ของ repo ของ thread นี้ (หรือไม่มี job นี้อยู่จริง) — ยังไม่ได้ส่งให้ LLM
> ทำงานต่อจาก job 269c5140
[✅ ส่งเลย]
```

The English UI says the same. The quote is the owner's own words, flattened and cut at 200 chars
(`job_hold::excerpt`).

## Limits

- The scope compares repo keys (`common::repo_identity`), so a job of the same folder under a new
  thread passes without a card — that is the intended case.
- A 👍 by a non-owner click is refused by the router's owner filter like every other card.
- The hold does not survive a bot restart mid-card: the row stays, but the card's buttons are only
  answered while the bot runs; the owner's next message naming the id replays the flow.

## Tests

- `test:bot/job_hold::*` (custom ids round-trip, the 200-char excerpt, the one-shot approval, a new
  hold clearing it).
- `test:bot/commands::the_job_hold_send_click_queues_the_held_prompt_as_a_turn` and
  `test:bot/commands::the_job_hold_drop_click_clears_the_row_and_a_late_send_says_so` (the click
  reaches `router::click`, so the id and the kind are both right).
- `test:bot/memory_inject::a_job_id_belongs_only_to_the_repo_its_marker_names`.
- `test:bot/jobs::` hold gate (fake backend answers `held_job`, the run posts the card, no turn).
- `test:bot/backends::the_job_hold_checks_every_named_id_one_card_at_a_time` (the real
  `Backends::held_job` over a real store: this repo's id then an unknown one holds the unknown;
  two unknown ids hold one at a time, both ✅ let one run through, then it holds again).
- Smoke `smoke:S11.157` ([smoke-checks](smoke-checks.md)): the real card through the real test
  channel, read back, both buttons parsed, the ✅ spent once. A real client click is not driven.
