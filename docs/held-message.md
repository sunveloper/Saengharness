# Held message cards

Design: [designs/held-message-cards.md](designs/held-message-cards.md). Code:
`crates/bot/src/held_message.rs`. Status 2026-12-05: pure core only; dispatch hold, router
clicks, turn-end flush and boot reset are wired in a later step.

## Config
- `[saengharness] hold_busy_messages = true` (`keys::SAENGHARNESS_HOLD_BUSY_MESSAGES`, generated
  from `config.example.toml` by `crates/common/build.rs`; no hand edit in `keys.rs`).
  Reader: `held_message::enabled(&Settings)`. Off = every thread message queues its own turn (FIFO).

## State (`cards` table, `kind = 'held'`, no migration)
- `Held {id (32 lowercase hex), channel, no, prompt, message: Option<u64> (owner msg id),
  status, queued_seq: Option<u64>, turn_job, card (card msg id, set by insert)}` as `cards.state` JSON.
- `Status`: `Waiting | Queued | Sent`. Restart never expires a card: not-`Sent` goes back to `Waiting`.
- Rows live 14 days (`KEEP_DAYS`) from post or last change; `insert` drops expired rows.
- `No.`: `next_no(cards, channel)` = 1 when the thread has no `Waiting`/`Queued` card, else max+1.

## Render
- `text(&Held, View)`: `📨 No. X <held message>` + `> excerpt` (`job_hold::excerpt`, 200 chars) + status line (`t!`).
- `components(&Held, rank, View)`: one row, 3 buttons; `View = TurnRunning | TurnEnded | Restarted`.

| state | 1 `Send now` | 2 `Send in next turn` | 3 `Cancel queue` |
|---|---|---|---|
| Waiting, TurnRunning | Secondary off | Primary on | Danger off |
| Queued, TurnRunning | Secondary off | Primary off, label `Queue #n` (th `คิว #n`) | Danger on |
| any not Sent, TurnEnded/Restarted | Success on | off | off |
| Sent | all off | | |

- `message(..)` = text + components, `DeleteButton::Never` (no ✖).
- `rank(&thread_cards, &held)`: 1-based among the thread's `Queued` cards by `queued_seq`.
- `refused_text()`: chat line for button 1 while a turn runs.

## Custom ids
- `saengharness:held:<now|next|cancel>:<32 hex>`; `custom_id(Action, id)`, `parse(cid) -> Option<(Action, &str)>`
  rejects other kinds, unknown actions, uppercase/short ids.

## Store ops (each one `common::store::write` transaction)
- `insert(cards, card_msg, &mut Held)`, `load(cards, card_msg, id)`, `save`, `list(cards, channel)`.
- `press_next(cards, card_msg, id, running_job)`: `Waiting` and `running_job == turn_job` = `Queued`,
  `queued_seq` = thread max + 1 (press order). Otherwise unchanged (late press: caller repaints ended row).
- `cancel(..)`: `Queued` = `Waiting`, `queued_seq = None`; caller repaints others with new `rank`.
- `mark_sent(..)`: button 1; returns the card BEFORE the change (`Sent` there = already sent, no replay).
- `take_queued(cards, channel, turn_job)`: `Queued` cards of that job sorted by `queued_seq`, stored `Sent`.
- `reset_on_boot(cards)`: every live not-`Sent` row = `Waiting`, `queued_seq = None`; returns them
  for the restart repaint; logs `op=held_message held: restart reset count=N`.
- Missing row or id mismatch = `Ok(None)` (gone).

## Flush prompt (English except the owner's text)
- `flush_prompt(&queued, gate_open)`: 1 card = its prompt verbatim; 2+ = `The owner sent these N
  messages while the previous turn ran, in queue order:` + `1. (card No. X)\n<text>` blocks;
  `gate_open` prepends `GATE_NOTE` (`[Automatic delivery] ... NOT an answer ... stays undecided ...`).

## Tests
`cargo test -p bot --lib held_message`: state-table rows (incl. no ✖), custom id round-trip/reject,
press order ranks + cancel re-rank + late press, take_queued order + Sent + `No.` restart,
flush prompt single/multi/gate note, reset_on_boot.
