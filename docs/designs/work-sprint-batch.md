# Run a whole sprint from one button (`!work now`)

Owner 2026-12-09. Status: implemented. Option C of five (A run all, B command, C run all + stop on
fail + stop button, D multi-select, E one group run): the owner chose C.

## Goals
- After `!work now` posts the approval cards, one summary message per sprint (`plans` order:
  current, then next) with `▶️ Run all (<sprint name>)`.
- Click: every approval card of that sprint still `open` runs, one at a time, in card order, each
  as today's `run_approval` (same branch/thread/deploy gate per card; ✏️ edits are used).
- The batch stops when a card does not end cleanly; the cards not started stay `open` (the owner can
  still press their own ✅).
- `⏹ Stop` on the summary: the running card finishes, no further card starts.
- `▶️ Resume` on a stopped batch: runs its remaining `open` cards.
- Survives a restart (batch state in the DB).

## Non-Goals
- No parallel runs (the `poll_lock` queue stays one card at a time).
- No cancel of the card in progress (`⏹` waits for it).
- No change to single-card ✅/✏️/❌ or to the auto poll.
- No multi-select.

## Design
### Store (`work.rs` schema, next to `APPROVAL_SCHEMA`)
- New table `azdo_work_batches (id, sprint_path, sprint_name, approval_ids TEXT /* JSON, card order */,
  channel_id, message_id, status, current_approval, stop_reason, created_at, updated_at)`.
- `status`: `open` | `running` | `stopping` | `stopped` | `done` | `superseded`.
- Transitions use CAS like `approval_cas`.

### Posting (`post_approvals`)
- Track the posted approval ids per sprint (the `ApprovalGroup` already carries its sprint).
- After a sprint's cards: supersede every older `open`/`stopped` batch of the same `sprint_path`
  (repaint it to superseded, buttons removed). Insert the batch row, then post the summary:
  `### 📦 <sprint name> (<dates>) — <n> cards` and one `WI #<parent> <title>` line per card, plus the
  `▶️` button. Skip the summary for a sprint with 0 posted cards.
- Custom ids: `saengharness:work:batch:<verb>:<batch_id>`. `verb` is `run`, `stop` or `resume`.
  The parser goes next to `approval::parse_custom_id`, and routing goes through the same click handler.

### Run loop (`Work::run_batch(batch_id)`, spawned via `self.spawn`)
- Click `run`/`resume`: CAS `open|stopped -> running`, then repaint the summary as running, with
  `⏹` and progress `k/n`.
- For each approval id in order:
  - Re-read the batch: `stopping` -> CAS `-> stopped` (reason `stopped by owner`) and exit.
  - Approval not `open` (rejected, superseded, already approved by hand) -> skip, no stop.
  - CAS approval `open -> approved`, repaint that card approved, set `current_approval`, then
    `run_approval(row).await` (it takes `poll_lock` itself).
  - Judge the outcome from the store rows of the card's children after `run_approval` returns:
    - **clean**: every child row is `codes_review`, `deploying` or `done`. Continue.
    - **failed**: any child row is `failed`/`stale`, or the approval went back to `open` (start
      failure). Stop with reason `WI #<id> failed: <row note>`.
    - **parked**: any child row is `waiting_details`/`waiting_answer` (the card waits for the
      owner). Stop with reason `WI #<id> waiting for an answer`.
  - Stop = CAS `running|stopping -> stopped`, `stop_reason` set, summary repainted with the reason
    and `▶️ Resume`, plus one main-channel line naming the card and its thread.
- All handled: `done`, summary repainted `✅ <sprint>: k/n cards ran`.
- `⏹` click: CAS `running -> stopping`, summary shows `⏹ stopping after WI #<current>`.
- A deploy gate wait is not a failure: `deploying` counts as clean (CI is checked asynchronously).

### One-thread mode (2026-12-11, [work-sprint-one-thread](work-sprint-one-thread.md))
With `[azdo] batch_sprint_one_thread = true` (default) the loop above is replaced: all `open` cards
run as one `run_parent_batch` (one thread, one branch, one merge commit); a failed card is dropped
instead of stopping the batch, ⏹ stops before the next parent. `false` = the per-card loop above.

### Restart (`recover`)
- `running`/`stopping` batches -> `stopped` with reason `bot restarted`. The interrupted card is
  already failed by today's recover. The summary is repainted with `▶️ Resume`.

### Logs
- INFO `work: batch start|card|stop|done` with `batch= sprint= approval= parent= k= n= reason=`.
- ERROR on a store/CAS/post failure, with `next=`.

## Implementation plan
1. `work.rs`: schema + store helpers (`insert_batch`, `batch`, `batch_cas`,
   `set_batch_message`, `batches_open(sprint_path)`), status constants.
2. `work/approval.rs`: `batch_custom_id`/`parse_batch_custom_id`, `batch_card(batch, cards)`
   and `batch_repaint(status, ..)` (Discord text via `t!(th:.., en:..)`).
3. `work.rs`: `post_approvals` posts the summary per sprint and supersedes older ones. Add the
   click routing for `run`/`stop`/`resume`, `run_batch` with the outcome judge (a pure function
   `batch_outcome(rows) -> Clean|Failed(reason)|Parked(reason)`), and the `recover` step.
4. Tests (`crates/bot/tests/daily_work.rs`, names contain `batch`):
   - `batch_outcome` for each row status.
   - Summary per sprint, in sprint order.
   - Run all runs every card in order (fake host records turns).
   - A failed card stops the batch, and later cards stay `open`.
   - A parked card stops the batch.
   - `⏹` mid-run stops after the current card.
   - `▶️ Resume` runs only the remaining open cards.
   - A card rejected by hand is skipped.
   - A new `!work now` supersedes the old batch.
   - Restart turns `running` into `stopped`.
5. Docs: `docs/daily-work.md` gets a `!work now` batch section (buttons, statuses, stop rules).

## Verification
- `cargo test -p bot --test all batch`
- `cargo test -p bot --test all daily_work`
- `cargo fmt -p bot -- --check`
- Live (manual): `!work now`, press `▶️` on the current sprint, and watch the cards run one by one.
  Press `⏹` during the second card. Check the summary shows stopped and the rest stay open.

## Deviations (W4, 2026-12-09)
- Extra column `lines`: the summary's header and card lines as posted, so a repaint keeps them
  without re-reading AzDO.
- Status `done` is the constant `approval::FINISHED` (`approval::DONE` would read like the row
  status `work::DONE`).
- Outcome judge reads only child rows written since the card started (`updated_at >= start`); a
  row status other than the clean/parked ones (e.g. `implementing`) counts as failed.
- `recover` repaints the summary but posts no extra main-channel line (the card's own restart
  notice already names it).

## Risks
- Next-sprint cards started early go `In Progress` before the sprint begins (owner's choice to press).
- A long batch holds `poll_lock` per card. The auto poll waits between cards, as it does today with
  manual ✅ presses.
