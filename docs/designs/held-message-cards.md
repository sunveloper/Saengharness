# Held message cards (owner 2026-12-05)

An owner message typed into a thread while a turn runs is held behind a card instead of being
queued straight to the backend.

## Today (read from code, 2026-12-05)
- `dispatch.rs` (~l.812-845): a thread message goes peak gate, then `gate_card::Replies::answer`
  (an open gate turns the text into its resume prompt), then wakeup notes, then `Job{kind: Owner}`.
  No busy check.
- `Jobs::start_with` (`jobs.rs` ~l.920) registers the job in `state.running[channel]` at once and
  `run_job` posts its ⏳ connecting card, then waits on `channel_lock(cid)` (~l.1956): FIFO per
  thread, every message gets its own turn, no way to hold or cancel one except 💀.
- `Jobs::queued_behind` (~l.3717): a second registered job pauses the bot drivers
  (`next_turn::Facts::held`, [next-turn](../next-turn.md)).

## Goals
- G1 Thread message while `Jobs::is_running(cid)` = no job; post a held card, keep the text.
- G2 Card per message, numbered `No. X`, 3 buttons, no ✖.
- G3 Queued cards go out as ONE turn when the running turn ends, in queue order (press order of
  button 2; owner 2026-12-05 D1). The queue position shows on button 2.
- G4 Queued text during an open gate / ask_user carries an English note: not an answer.
- G5 Restart: buttons 2+3 disabled, button 1 still works.
- G6 One config switch, on by default; off = today's FIFO behavior.

## Non-goals
- Steering a running turn (mid-turn injection): no backend supports it ([harness](../harness.md)).
- Holding commands (`!...`), shorthands, card turns, main-channel messages, the message that opens
  a thread / binds a folder, bot turns (goal, `!auto`, `!continue`, chain, scheduler).
- Editing the held text.

## Design

### Hold point
- `dispatch.rs`, after the peak gate, BEFORE `Replies::answer` and wakeup notes (both run at send
  time, so a gate answered meanwhile is read fresh): `message.parent.is_some() && switch on &&
  jobs.is_running(cid)` = `held_message::hold(..)`, return.
- Kept: the caption prompt, `asked` (`MessageRef`, so attachments resolve as today), channel,
  `repo`/`new_thread` are always `None`/`false` here.

### Card
- New module `crates/bot/src/held_message.rs`; store = table `cards`, `kind = 'held'` (no
  migration, as [held-notice](../held-notice.md)); state JSON
  `{id, channel, no, prompt, message, status, queued_seq, turn_job}`.
- `status`: `Waiting` | `Queued` | `Sent` | `Expired` (restart cleared a queue mark is NOT
  `Expired`: it goes back to `Waiting`).
- `No. X`: per-thread counter, 1 at the first hold after the thread had no `Waiting`/`Queued`
  card, +1 per hold. Stored in the state, never recomputed.
- `turn_job` = the running job id at hold time (`JobControl::running(cid)` first id).
- Text (`t!` th/en): `📨 No. {X} ข้อความรอส่ง` + quoted excerpt (`job_hold::excerpt`, 200 chars)
  + status line (`รอ turn ปัจจุบันจบ` / `เข้าคิวแล้ว: ส่งเมื่อ turn นี้จบ` / `ส่งแล้ว` / `ยกเลิกคิวแล้ว`).
- `DeleteButton::Never` (no ✖). Custom ids `saengharness:held:<now|next|cancel>:<32 hex id>`;
  router kind `held`, owner guard as every card.

### Buttons (state table)
| state | 1 `ส่งทันที` | 2 `ส่งใน Turn ถัดไป` | 3 `ยกเลิกคิว` |
|---|---|---|---|
| Waiting, turn running | Secondary, disabled | Primary, enabled | Danger, disabled |
| Queued, turn running | Secondary, disabled | Primary, disabled, label `คิว #n` | Danger, enabled |
| Waiting, turn ended (not queued) | Success, enabled | disabled | disabled |
| Sent | all disabled | | |
| after restart (any not Sent) | Success, enabled | disabled | disabled |

- Orange does not exist in Discord: button 2 is Primary (blue), owner answer.
- 1 press: `Sent`, all disabled, prompt replayed as an owner turn through the same steps the
  dispatcher skipped (`Replies::answer`, wakeup notes): a typed-like message, so it answers an
  open gate like a typed reply does. Stays enabled with no time limit (owner: keep it).
- 1 press while a turn runs in the thread (`Jobs::is_running(cid)`, e.g. another card sent
  first; owner 2026-12-05 D3): refused, nothing sent, card unchanged (button 1 stays green and
  pressable); one short plain chat line (`t!`: `⏳ มี turn กำลังทำงาน: รอให้จบแล้วกดใหม่`).
  No repaint to gray on turn start.
- 2 press: allowed only while `turn_job` still runs; `Queued`, `queued_seq` = press order.
  Label becomes `คิว #n` (`Queue #n`), n = 1-based rank among the thread's `Queued` cards by
  `queued_seq`. Late press (turn ended between render and click) = repaint to the ended row,
  no queue.
- 3 press: only `Queued`; back to `Waiting` (button 2 enabled again if `turn_job` still runs).
  Every other `Queued` card of the thread behind it is repainted with its new rank.
- Repaints use `EditQueue::respond_edit` on click, `queue_edit` from the turn end.

### Turn end flush (`Jobs::run_job` finish, before `Facts` are read)
1. `held_message::take_queued(cid, turn_job = this job)`: every `Queued` card of the thread,
   sorted by `queued_seq` (queue order shown on button 2).
2. None queued: skip to 4.
3. One prompt: 1 card = its text; 2+ = English wrapper `The owner sent these N messages while
   the previous turn ran, in queue order:\n\n1. (card No. 3)\n...\n\n2. (card No. 1)\n...`. When the finished turn left
   an open gate (`GateStore::has_open`) or an ask (`asked_user`): prepend `[Automatic delivery]
   These messages were queued by the owner while the previous turn ran. They are NOT an answer to
   the question you asked in the previous turn; that question stays undecided. Do not treat
   anything below as its answer.` and do NOT call `Replies::answer` (gate stays open).
   Job `{kind: Owner, message: first card's message}`; started BEFORE `Facts` are read so
   `queued_behind` is true and bot drivers yield (owner turn first).
   Cards: `Sent`, repainted.
4. Every other card of this `turn_job` still `Waiting`: repaint to the ended row.
- Error turn and 💀-killed turn count as ended: the flush runs.
- Prompts to the backend stay English except the owner's own text (AGENTS.md language rule).

### Restart
- Boot (`lifecycle.rs`, after READY): every `held` row not `Sent`: `status = Waiting`, repaint to
  the restart row. Expiry/prune: `expires_at` = post + 14 days like notices; an expired row's
  click = gone text.

### Config
- `[saengharness] hold_busy_messages = true` (`keys::HOLD_BUSY_MESSAGES`), read per message.
  Off = today's path.

### Logs (`op=held_message`)
- INFO `held: posted` (id, channel, no, turn_job, len); `held: click` (id, button, from, to);
  `held: flush` (channel, job, cards, gate_note); `held: restart reset` (count);
  `held: send refused` (id, channel, running job, reason `turn running`).
- WARN late/invalid click (id, reason). ERROR store write / card send failure (id, channel,
  error, next: `message sent as a normal turn` = fall back to today's FIFO so text is never lost).

## Implementation plan (one coder, one item)
1. `held_message.rs`: state, render(state, running) -> components, custom id parse, store
   read/write on `cards`, `take_queued`, merge prompt + gate note. Unit tests in-module.
2. `dispatch.rs` hold branch + `keys::HOLD_BUSY_MESSAGES` + `config.example.toml`.
3. `router.rs` / `router/clicks.rs` kind `held`: three clicks, owner guard, replay as `Turn`.
4. `jobs.rs` finish: flush before `Facts`; repaint the ended row.
5. `lifecycle.rs` boot reset.
6. Docs: new `docs/held-message.md`, README Turns row, `dispatch.md` step, `next-turn.md`
   (owner held turn yields bot drivers), `router.md` kind list, `config.md` if keys are listed.
- Tests (red first): busy thread message = card not job; idle = job; 2 queued cards out of 3 =
  one turn in press order, third card ended row; button 2 label shows `คิว #n` and the ranks
  shift after a cancel; button 1 while a turn runs = refused + chat line, card unchanged; gate open at flush = note prefix and gate still
  open; button 1 replay answers an open gate; cancel re-enables button 2; late 2-press after end
  = no queue; restart reset row; switch off = FIFO; no ✖ on the card.

## Verification
- `cargo test -p bot --lib held_message`, `cargo test -p bot --test all held` and the touched `dispatch`/`jobs`/`router`
  tests (exact filters from the coder's report).
- Optional manual Discord smoke in the test channel; a real client click stays unverified.

## Implementation deviations (drift review 2026-12-05, accepted as minor)
- No `Expired` status: an expired or unknown card click = WARN log + silent ack, no gone text.
- Click log has no `from` field; a late button-2 press repaints without a WARN line.
- `hold_busy_messages` is read once at boot (`BootSettings`), not per message: a change needs a restart.
- A turn whose thread is closed returns early: no flush; its queued cards stay `Queued` until the
  next boot resets them to `Waiting` (button 1 still sends them, no text lost).

## Owner decisions (2026-12-05)
- D1 Card `No.` = arrival order; merge order = queue (press) order, shown as `คิว #n` on button 2.
- D2 Button 1 = typed-like (can answer an open gate); only the auto flush adds the "not an answer" note.
- D3 Button 1 stays green; a press while a turn runs is refused with one short chat line.
- D4 A 💀-killed turn still flushes the queue.
