# Held message cards

Design: [designs/held-message-cards.md](designs/held-message-cards.md). Code:
`crates/bot/src/held_message.rs` (core), `crates/bot/src/router/held.rs` (clicks). Status
2026-12-05: wired (dispatch hold, router clicks, turn-end flush, boot reset).

## Config
- `[saengharness] hold_busy_messages = true` (`keys::SAENGHARNESS_HOLD_BUSY_MESSAGES`, generated
  from `config.example.toml` by `crates/common/build.rs`; no hand edit in `keys.rs`).
  Reader: `held_message::enabled(&Settings)`, read once at boot into `BootSettings::hold_busy_messages`
  (a change needs a restart). Off = every thread message queues its own turn (FIFO).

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

## Wiring
- Boot (`Bot::assemble_with`): `Dispatcher::with_held(cards, jobs)` when the switch is on;
  `Router::with_held(Replay{replies: gate_card::Replies, jobs: job queue sender})` always.
- Hold (`Dispatcher::hold`, [dispatch](dispatch.md) step 10b): thread message (`parent` set) after
  the peak gate, before `Replies::answer` / wakeup notes, while `JobControl::running(cid)` is
  non-empty: post card, `insert`, INFO `held: posted`; no job. Not held: commands, shorthands, card
  turns (`Input::Turn`), main channel, the thread-opening message. Send/store failure = ERROR
  `op=held_message ... next="message sent as a normal turn"`, the normal job runs.
- Clicks (`Router::held`, kind `held`, owner guard as every kind). `running` = `JobControl::running(channel)`.
  - `next`: `press_next(.., running.first())`; respond_edit the card (rank on button 2), queue_edit every
    other `Queued` card of the thread with its rank (`repaint_queued`). Late press (turn_job not
    running) = card repainted to the ended row, nothing queued.
  - `cancel`: `cancel`; card back to Waiting row; others re-ranked.
  - `now`: any job running = silent ack + one plain chat line `refused_text()`, card unchanged, INFO
    `held: send refused`. Else `mark_sent`, card all disabled, then `owner_spoke` + `dispatch::typed_prompt`
    (gate answer + wakeup notes, owner D2) -> `Job{kind: Owner, message: card's asked}` on the job queue.
  - Malformed id / gone row = WARN `held: click ignored` + silent ack; store error = ERROR + ack.
- Flush (`Jobs::flush_held`, [jobs](jobs.md#flow-run_job), before `next_turn::Facts`):
  `take_queued(ch, job id)`; non-empty = `self.start(Job{kind: Owner, message: first.asked(),
  prompt: flush_prompt(queued, gate_open || asked_user)})`, so `queued_behind` is true and bot
  drivers yield ([next-turn](next-turn.md)); `Replies::answer` is never called (gate stays open).
  Queued cards repainted `Sent`; this job's other unsent cards repainted `View::TurnEnded`.
  Runs on error and killed turns; skipped on the closed-thread early return (nothing to repaint).
- Boot (`Bot::on_ready`, first READY, jobs wired): `boot_repaint` = `reset_on_boot` then every row
  repainted `View::Restarted`; store error = ERROR `held: restart reset failed`, boot goes on.

## Tests
Wiring: `cargo test -p bot --test all held` (`held_message::*` in `tests/held_message.rs`: hold /
idle / switch off / store failure, next ranks + cancel re-rank, late next, now refused, now answers
a gate, restart repaint; `jobs::held_flush_*`: press-order flush + ended row, gate note + gate open).
Core: `cargo test -p bot --lib held_message`: state-table rows (incl. no ✖), custom id round-trip/reject,
press order ranks + cancel re-rank + late press, take_queued order + Sent + `No.` restart,
flush prompt single/multi/gate note, reset_on_boot.

## Smoke
- 2026-12-05 (resolved same day: the owner copied `.dev` with its own test channel): No `.dev/config.toml` in the main checkout, so there is no test-bot token or
  test channel to post to (`.worktreeinclude` copies nothing). The owner copies the config in;
  agents never read or write secrets (AGENTS.md). A plain copy of the root `config.toml` works,
  but its `DISCORD_CHANNEL_ID` is the live bot's own channel: set a separate test channel in
  `.dev/config.toml` before any smoke ([agent-lessons](agent-lessons.md), [lifecycle](lifecycle.md) gate B).
- `tests/smoke_held_message.rs` (S11.292, `--ignored`, green 2026-12-05 in the test channel, 6.4 s; its doc comment still says S11.290):
  posts 5 cards (Waiting+TurnRunning, Queued rank 2+TurnRunning, TurnEnded, Restarted, Sent),
  reads each back, asserts each button's label, enabled state and `held_message::parse` round
  trip, asserts no `bot::out::DELETE_CUSTOM_ID`, deletes the cards. Run:
  `cargo test --test all smoke_held_message:: -- --ignored --nocapture`.
- Never drivable by an agent: a real client click and a real long turn in the test thread. Those
  stay a manual owner check: send 3 messages during a turn, queue 2, cancel 1, press button 1 while
  the turn runs, then confirm one merged turn in queue order.
