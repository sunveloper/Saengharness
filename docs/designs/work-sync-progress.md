# `!work sync`: idle-restart hold and a live progress card

Status: built 2026-11-30 (owner approved; drift review passed). As-built reference: [work-board](../work-board.md).
Request: owner 2026-11-30: `sync Azure Boards...` never finishes; keep `Sp N` as the only sprint
name; show the sync live as a progress card in the main channel (current step, steps done,
ticking elapsed time, like the normal job ⏳ card).

## Findings (log `<data>/logs/saengharness.log`, pid 23576)
- `18:34:05` `work-board: sync start run_id=1`; `18:34:07` 18x `sprint skipped name=Sprint N`;
  `18:34:15` `idle_restart: self-restart reason=idle 30 min` then `boot: shutdown`. No
  `scope synced` / `sync done` / `scope failed` line: the restart killed the sync task.
- Root cause (confirmed by code): `BoardSync::run` (`crates/bot/src/work/board_sync.rs`) holds no
  `common::busy::hold`, so `idle_restart::busy_reasons` sees an idle bot. `state_sync`, `codegraph`,
  `consolidate`, `warmup` all hold one. Result: `finish_run` never runs, no summary is posted,
  `/work` polls until its 15 min deadline (`assets/web/work.js`).
- Sprint names `Sprint 1..18` do not match `SPRINT_RE = ^Sp ([0-9]+)$`: owner decision 2026-11-30
  keeps `Sp N` only (no change). A run whose every sprint was skipped still says so on the card.

## Goals
- G1: a running board sync blocks the idle self-restart.
- G2: every sync (`!work sync` and `POST /api/work/sync`) shows one live card in the main channel:
  current step, finished steps with counts, elapsed time ticking; edited to a final state at the end.

## Non-Goals
- No change to `SPRINT_RE`, sync order, store schema or the `/work` page.
- No cancel button; no per-HTTP-call lines.
- Not reusing the job ⏳ card machinery (`LiveProgress` tick loop is tied to jobs/stdout parsers);
  only its helpers (`format_elapsed`, embed colour/style) are reused.

## Design
1. Busy hold: in `BoardSync::run`, right after `try_lock` succeeds,
   `let _busy = common::busy::hold("work-sync");` (lives until `run` returns).
2. Progress state in `BoardSync`: a `tokio::sync::watch::Sender<Option<SyncProgress>>`.
   `SyncProgress { run_id, started: Instant, steps: Vec<Step>, current: Option<String>, outcome: Option<Outcome> }`,
   `Step { scope, text }` (e.g. `Demo Project/Demo Project Team · sprints: 0 kept, 18 skipped (not \`Sp N\`)`).
   `run`/`sync_scope` call a small `note(step)` / `begin(current)` at each numbered step of the
   flow in docs/work-board.md (1 sprints, 2 columns+settings, 3 ids per sprint `i/N`, 4 items,
   5 parents, 6 types, 7 comments `i/N`, 8 store write, prune). `outcome` set at the end:
   ok / partial / failed with the `SyncReport` counts or the error. `subscribe()` returns a receiver.
   `None` = no sync since boot.
3. Card driver in `Work` (`crates/bot/src/work.rs`): `attach_board` spawns one task that waits on
   the receiver (`changed().await`, no polling). On a new `run_id`: post the card to `main`
   (fallback: none, log WARN `work-board: no main channel, progress card skipped`), then until the
   outcome is set re-render every `LIVE_CLI_PROGRESS_INTERVAL_S` tick (existing key, default 5 s)
   or on change, whichever first, through `EditQueue::queue_edit` (replaces a pending edit, so the
   queue never piles up). Final edit on outcome, then `EditQueue::close`.
4. Card render: pure fn `board_sync::progress_embed(&SyncProgress, now) -> Embed` (testable):
   author `🔄 sync Azure Boards…` / `✅ sync เสร็จ` / `⚠️ sync บางส่วนไม่สำเร็จ` / `❌ sync ไม่สำเร็จ`
   (`t!(th:, en:)`), description = numbered finished steps (`✅ ...`) then `⏳ <current>` in the
   job card's code-block style (tail-cut to `DESCRIPTION_BUDGET`), field `⏱️ <format_elapsed>` and,
   when done, the summary counts and `http://127.0.0.1:<port>/work`.
5. Existing `!work sync` text replies (`🔄 ...`, `✅ sync เสร็จ ...`) stay unchanged in the command
   channel; the card is additional.
6. Logs: INFO `work-board: progress card posted run_id= channel= message=`, INFO
   `work-board: progress card final run_id= outcome= ms=`, WARN on a failed post/edit with
   `next = "sync continues without the card"`. Sync never waits on Discord.

## Implementation plan (one coder item W1)
- `crates/bot/src/work/board_sync.rs`: busy hold, `SyncProgress`, watch sender, step notes,
  `progress_embed`.
- `crates/bot/src/work.rs`: card driver task in `attach_board`.
- `crates/bot/tests/work_board.rs`: tests
  - `sync_holds_the_idle_busy_flag` (fake AzDO stalls a response; `common::busy::active()`
    contains `work-sync` during the run, not after).
  - `progress_lists_each_step_and_the_outcome` (subscribe, run against `base()`, final snapshot has
    the sprint, items, comments and store steps and an ok outcome).
  - `progress_embed_shows_current_step_and_elapsed` (pure render: running vs done vs failed,
    `⏱️ 1m 5s`).
  - `work_sync_posts_a_progress_card_in_the_main_channel` (work rig with `main` set: one embed
    message in main, last edit carries the done author).
- Docs: `docs/work-board.md` (Commands, Sync flow, Logs, Tests), `docs/idle-restart.md` busy names list if it enumerates them.

## Verification
- `cargo test -p bot --test work_board`

## As built (2026-11-30)
- Card repaint tick is a constant 5 s (`SYNC_CARD_TICK` in `work.rs`), not `LIVE_CLI_PROGRESS_INTERVAL_S` (the setting is not on `Work`); a step change repaints at once.
- `progress_card_driver` runs on a plain `tokio::spawn` from `Work::attach_board`, not `Work::spawn`, so `join_background` never waits on it; it ends when the `BoardSync` (the watch sender) drops.
- Step and current-step labels are `t!(th:, en:)`; tests assert order and numbers, not words.
- Test helper `WorkRig::texts` skips embed-only messages so text-reply assertions count text only.
- No main channel: one WARN `no main channel, progress card skipped`, sync and text replies unaffected (test `work_sync_without_a_main_channel_posts_no_card_and_still_summarises`).
- Final edit uses `EditQueue::flush_edit` (guaranteed landing), then `close`; repaints use `queue_edit`.
- `SyncProgress` gained `ended` (freezes elapsed on the final card), `Step` gained `ok` (❌ icon on a failed step).
- Driver keys a new card on `SyncProgress::started` (an `Instant`), not `run_id` (0 when `start_run` fails).
- `live_progress::embed` and `author` are `pub(crate)` for the card's style.
- Untested: a failed Discord post/edit of the card (logged WARN, sync continues).
