# Daily work (`bot::work`, `!work`)

Full-auto loop on the Azure DevOps cards assigned to the owner (M8.1; auto-only since owner order 2026-11-20 — the
plan/approve/replan steps and the click buttons are gone; ROADMAP3 M1–M4, 2026-11-24, made the card
thread a workspace thread). For a card whose state is in `auto_states` and whose `System.CreatedBy`
is `auto_creator`, the bot syncs the workspace repos (`git fetch`, ff-only pull of the clean ones),
opens a thread like the dashboard's `My Computer` button on the workspace (`docs_path`, else
`repo_path`) and runs the `My Computer` instruction turn there, triages the card, cuts
`feature/WI-<id>-<date><seq>`, runs one implementation turn (prompt echoed as `prompt.md`), commits
`feat(WI-<id>): <title>` through the repo's own hooks (one fix turn per rejection, `commit_fix_rounds`),
pushes, merges `--no-ff` into the base branch (the merge message carries the `#id` mention, so Azure
Repos auto-links that one commit; the bot writes no link), pushes the base and sets the state to
`code_review_state`. Afterwards it watches the card: `Done` ends
it, an `impediment_states` card runs the loop again (up to `max_attempts`).

A card that has children is a heading (owner 2026-11-20): the loop works its oldest open child and
writes the state **there**, reads the parent's text as the fuller description
and names both in the prompt. After `Code Review` an `Impediment` card is worked only when
something was written after that transition (a new `rev` or a new comment); until then every poll
leaves it alone (owner 2026-11-20).

## Where
- `crates/bot/src/work.rs`: `Config::from_settings`, `within_work_hours`, `Store` (SQLite),
  `needs_auto`, `in_auto_state`, `creator_allowed`, `work_target`, `group_children`,
  `parse_rank_order`, `WorkHost` trait,
  `Work` (poll, `run_card`, `run_fix`, `watch_reviews`, `recover`, `handle_command`), `run_loop`,
  `KIND = "work"`, statuses, `SCHEMA` + `AUTO_SCHEMA`.
- `work/azdo.rs`: REST client (reqwest, Basic `:<PAT>`, WIQL, `fetch_by_ids`, `fetch_work_plan`
  (my cards grouped by parent, the parent's other children and my own cards' children in
  `WorkPlanGroup::children`), `comments`, `set_state`). Writes are `PATCH /_apis/wit/workitems/{id}` with
  `application/json-patch+json` (`add`/`replace` `/fields/System.State`; never `/relations/-`). Retries: 3 attempts on transport errors and 429/500/502/503/504, `Retry-After`
  honoured; 401/403 = `AzdoError::Auth` (the PAT needs `Work Items (Read & Write)`).
- `work/branch.rs`: branch names ([Branch names](#branch-names)). `work/git.rs`: fixed-argv git,
  120 s timeout, `create_branch`, `diff_report`, `commit_all`, `push`, `merge_into_base`.
  `work/prompt.rs`: implement / rank prompts ([Prompts](#prompts)) and `details_file` (D7: the
  `WI-<id>-details.txt` text, parent first, every field and comment, no cut; `details_text` and
  `DETAIL_CHARS` were deleted 2026-11-29). `work/approval.rs`: the `!work now` approval cards
  (`approval_groups`, `card`, `repaint`, `modal`, `parse_custom_id`; design
  [work-now-approval](designs/work-now-approval.md)). `work/host.rs`: `LiveHost` (real
  backend turn, session dir, thread backend pin + pending repo, job tree kill, and
  `start_job` = the turn as a normal job with its ⏳ progress card; `jobs: None` in tests
  falls back to `run`). Bind, start, kill, the turn's await/timeout and the starter thread are
  [card-job](card-job.md), shared with kanban.
- Wiring: `lifecycle/wiring.rs` builds `Work` into `Commands::work` and pushes `run_loop`; main
  channel = `DISCORD_CHANNEL_ID`. Dispatch: `!work` arm in `dispatch/commands.rs`.
- Tests: `crates/bot/tests/daily_work.rs` (fake AzDO server `crates/bot/tests/azdo_fake/mod.rs`,
  which also answers the comments endpoint and PATCH). Smokes: `tests/smoke_work.rs` (S8.1, S8.25).

## Commands
- `!work` / `!work help` (and any unknown subcommand): help, one `say` from `work::help(cfg)`: the
  command list, the `!work on|off` loop description rendered from live config (`poll_seconds`,
  `work_hours`, `work_days` as day names via `work_days_text`, `utc_offset`, `max_cards`,
  `settle`, `deploy_poll_seconds`; outside work hours the whole poll round is skipped, the deploy
  watcher runs at any hour), the `!work deploy` line (re-check now, never forces a pass), then
  `pick_rule_text`. Test `daily_work::bare_work_posts_the_help_and_status_posts_the_status`.
- `!work status`: status card (`### 📊 Azure DevOps daily work (อัตโนมัติ)`,
  poll on/off, repo, the pick rule, one line per stored card `🔍 **#id** title [status]`). Never
  calls AzDO. Icons (`icon`): `implementing` 🔧, `codes_review` 🔍, `deploying` 🚀, `waiting_details` ⏳,
  `waiting_answer` 🙋, `waiting_key` 🔑, `done` ✅, `failed` ❌, `stale` 💤, `''` (restarted by an approved `!work now`
  card, turn not done yet) 🆕, anything else •. Under the pick rule: `🗳️ รออนุมัติ N การ์ด`
  (`open` rows of `azdo_work_approvals`; test `daily_work::the_status_counts_the_cards_waiting_for_approval`).
- `!work deploy <WI id>` (deploy gate, [design](designs/work-deploy-gate.md)): `Work::rearm_deploy`
  sets the row (status `deploying`, or `failed` with note `deploy: ...`) and every such row with the
  same `sha` back to `deploying` (note `re-armed by !work deploy`, fresh `updated_at`; the sha's
  failure notices may post again; never passes a card: only a green containing build does), replies `🚀 ตรวจ CI ใหม่: WI #a, WI #b`, then runs one `Work::deploy_tick` (under
  `deploy_lock`, never `poll_lock`) in the background. Refused (gate off, bad id, row not a
  deploy row): `❌ <reason>` + WARN
  `work: deploy re-arm refused`. Test `daily_work::deploy_command_rearms_a_failed_row`.
  INFO `work: deploy re-armed` carries `via="id"`.
- `!work deploy` / `!work deploy last` (case-insensitive; owner 2026-12-09, replaces W16's
  re-arm of the newest card commit): `Work::redeploy_latest` queues a NEW run of pipeline
  `deploy_pipeline_id` on the head of `base_branch`, whoever authored it and even when it already
  deployed green (used to restart the service). `azdo::Azdo::queue_build(definition, branch)` =
  `POST {org}/{project}/_apis/build/builds?api-version=<api_version>` body
  `{"definition":{"id":<id>},"sourceBranch":"refs/heads/<base_branch>"}` (no `sourceVersion`:
  AzDO builds the branch head); PAT scope `Build (Read & execute)`. Reply
  `🚀 Redeploy queued: build <id> · `<branch>` @ `<sha7>` · <build_url>` (`?` when the reply has no
  `sourceVersion` yet), INFO `work: redeploy queued build= sha= branch=`. Gate off: `❌ The deploy
  gate is off ...` + WARN `work: redeploy refused`, no call. AzDO error: `❌ Redeploy failed:
  <error>` + WARN `work: redeploy failed` (`next=`); 401/403 also `report_auth`. Card rows are
  untouched: a `deploying` row whose sha the new build contains passes through the normal gate.
  The queued id is kept in memory (`deploy_queued`) and `deploy_cancel` skips it (INFO
  `work: deploy cancel skipped reason="queued by !work deploy"`), even when its `sourceVersion`
  equals a card's merge sha. Tests `daily_work::deploy_command_bare_and_last_queue_a_build_of_the_base_branch`,
  `deploy_command_bare_with_the_gate_off_queues_nothing`,
  `deploy_command_bare_reports_an_azdo_error`, `deploy_cancel_skips_a_build_queued_by_redeploy`.
- Pick rule = one resolver (ROADMAP §1 P3, 2026-11-23): `work::pick(cfg, card, forced) ->
  Result<(), Skip>` is what `auto_groups` applies (auto loop: `AZDO_AUTO_STATES` +
  `AZDO_AUTO_CREATOR`; forced: any card not `AZDO_DONE_STATE`), and `work::pick_rule_text(cfg)`
  is the one sentence both `!work help` and the status card print. Test
  `daily_work::the_help_and_the_status_print_the_one_pick_rule`; smoke S8.39.
- `!work sync`: mirrors the Azure Boards Sprint Taskboards (`Sp N` sprints, cards of
  `AZDO_SYNC_ASSIGNEE` + their direct parents) into the `azdo_board_*` tables for the `/work` page;
  the status card shows a `🗂️ Taskboard` line. Separate from the auto loop: [work-board](work-board.md).
- `!work on` / `!work off`: poll switch, persisted in `loop_switch` row `work` ([card-job](card-job.md#migration); survives restart). No row yet =
  `AZDO_AUTOSTART`.
- `!work now` (owner 2026-11-29, design [work-now-approval](designs/work-now-approval.md), W1):
  replies `🔄 poll Azure DevOps...`, then in the background `Work::post_approvals()` (replaced
  `poll_now()`; ignores work hours and `AZDO_AUTO_CREATOR`, no cap) reads `fetch_work_plan` and
  posts ONE approval card per parent group in the main channel. Nothing starts, no AzDO PATCH, no
  thread, no turn. Groups (`approval::approval_groups`, G1): (a) parent P with my not-Done cards
  under it; (b) a card of mine with children heads its own group of not-Done children (anyone's)
  and is not listed under its own parent; (c) a card with neither = solo group (it is its own
  child). A group with every child Done posts nothing.
  Sprints (2026-12-09): `Azdo::fetch_sprint_plans` reads the current sprint (`$timeframe=current`)
  and the next one = first `attributes.timeFrame` `future` node by `startDate` of
  `GET work/teamsettings/iterations` (no `$timeframe`); one WIQL per sprint. Cards of the current
  sprint come first, then the next sprint's. A parent already carded in the current sprint takes
  its next-sprint children onto that one card (no second card); such a child line ends
  ` · <its sprint name>` (`ApprovalGroup::child_sprints`). Pinned `AZDO_ITERATION_PATH` = that
  path only, no next sprint. Next-sprint read failure: WARN `work: next sprint unreadable` /
  `work: next sprint cards unreadable`, current cards still post. INFO `work: sprints resolved
  current=<path> next=<path|none>`. The auto loop (`poll_at`, `fetch_work_plan`) stays on the current
  sprint only.
  Never offered (2026-12-09): a child whose state = `code_review_state` (case-insensitive) or whose
  store row is `deploying`/`codes_review`. Reply `` `!work now`: ส่งการ์ดขออนุมัติ N
  ใบ (ต่อ parent) — กด ✅ เพื่อเริ่ม `` or `` `!work now`: ไม่มีงานที่ยังไม่ Done `` (no group at all). Groups present but
  no card posted (every send or row write failed): `` ❌ `!work now`: ส่งการ์ดขออนุมัติไม่สำเร็จ N ใบ
  — ยังไม่มีงานเริ่ม ลอง `!work now` ใหม่ ``. Each unposted card logs WARN `work: approval card not posted`
  (approval, parent); any unposted card adds one ERROR with the same message (`failed`, `posted`,
  `parents`). Test `work_now_with_every_card_send_failed_says_so`.
  - Card (D7): embed title `📋 WI #P <title>` (links to P), description = P type/state, then
    `Sprint: <iteration name> (14 Dec - 25 Dec)` (`approval::sprint_line`; name falls back to the
    path's last segment; dates omitted when missing), then one line per child `• WI #c <title> · <state>` (ids, titles, states only; titles cut at 120 and shorter
    when many; at most 30 lines, then `และอีก N ใบ: #..`), footer `อนุมัติแล้วเปิด 1 thread · … ·
    รายละเอียดทั้งหมดอยู่ในไฟล์แนบ`; attached `WI-<P>-details.txt` = `prompt::details_file(P, P comments,
    children + comments)` (comments read failure = WARN, the file says `(comments unreadable)`).
    No description or comment text in any content or embed. Buttons `saengharness:work:approve:<id>`
    ✅ อนุมัติ, `…:edit:<id>` ✏️ แก้ไข, `…:reject:<id>` ❌ ไม่ทำ (`<id>` = approval row id). Router arm
    `Some(work::KIND)` -> `Router::work` -> `Work::click`; not wired = ack + WARN `router: work
    click skipped`.
  - Supersede (D6): an older `open` row of the same parent -> `superseded`, its card edited
    `⏭️ แทนด้วยการ์ดใหม่`, buttons removed. A click on any row that is not `open` repaints it from
    its stored status plus `ℹ️ ตอบการ์ดนี้ไปแล้ว`.
  - ✏️ opens a modal (`saengharness:work:submit:<id>`; it answers the interaction, no defer): title
    (short, prefilled with P's title or the stored edit, max 200) + owner instructions (paragraph,
    `Input.paragraph = true`, optional, max 4000). Submit stores `title` (NULL when unchanged) and
    `instructions`, repaints content + buttons; the edit never sends embeds or attachments, so the
    file stays. Prefill title comes from an in-memory cache, after a restart from AzDO. Submit
    defers the interaction first (`defer_update`), then compares the title (that AzDO read may
    exceed Discord's 3 s window; test `a_submit_acks_the_click_before_reading_azure_devops`).
  - ❌: row `rejected`, card `🚫 ไม่ทำ` without buttons, nothing written.
  - ✅: `approval_cas(open -> approved)` (a second press reads `already`), card `▶️ อนุมัติแล้ว —
    กำลังเริ่ม` without buttons, then a spawned `run_approval`: waits on `poll_lock.lock()`,
    re-reads P + children (`fetch_by_ids`), drops Done ones (none left = row `approved -> empty`,
    terminal, card `ไม่มีงานเหลือ`; a later click repaints that text from the stored status, test
    `an_empty_approval_is_stored_and_a_later_click_keeps_its_text`),
    restarts every remaining child's row with `group_id = P` (`restart_row`, `Store::restart`) and
    runs them as ONE group run (`run_group`, [Flow](#flow) step 5g). A failed re-read (or P not
    returned) sets the approval back `approved -> open`, repaints the card with its buttons and
    posts `❌ WI #P: ... กด ✅ ใหม่ได้` in main (ERROR `work: group start failed`, test
    `a_failed_read_after_approve_reopens_the_card`). The parent is never written (a solo group's
    only target is the card itself, G1 c).
  - Tests `daily_work::work_now_posts_one_approval_card_per_parent_and_starts_nothing`,
    `the_approval_card_shows_ids_only_and_attaches_the_details_file`,
    `a_forty_child_card_fits_the_embed_limits`, `approval_custom_ids_round_trip`,
    `edit_opens_a_modal_and_submit_stores_and_repaints`, `reject_writes_nothing_and_repaints`,
    `a_second_work_now_supersedes_and_the_old_card_answers_already`,
    `a_double_approve_runs_the_group_once`,
    `the_automatic_loop_skips_cards_pending_owner_approval`; `commands::a_work_approval_click_reaches_the_work_feature`.
  - Sprint batch (owner 2026-12-09, design [work-sprint-batch](designs/work-sprint-batch.md)):
    after a sprint's last posted card, `post_batch` posts one summary per sprint (current, then
    next; none for a sprint with 0 posted cards): `### 📦 <sprint> (<dates>) — <n> การ์ด`, one
    `• WI #<parent> <title>` per card (`approval::batch_lines`, stored in the row as `lines`), a
    status line and one button. An older `open`/`stopped` batch of the same `sprint_path` turns
    `superseded` first (repainted `⏭️`, no button). Custom ids
    `saengharness:work:batch:<run|stop|resume>:<batch_id>` (`approval::parse_batch_custom_id`,
    checked first in `Work::click`; router untouched). Statuses `open` (▶️ รันทั้งหมด) | `running`
    (`⏳ k/n · WI #P`, ⏹) | `stopping` (`⏹ จะหยุดหลัง WI #P`) | `stopped` (`⏸ <reason>`, ▶️ ทำต่อ) | `done`
    (`✅ <sprint>: k/n`) | `superseded`. ▶️/Resume: `batch_cas(open|stopped -> running)`, spawn
    `run_batch`: per approval id in order, re-read the batch (`stopping` -> `stopped`, reason
    `stopped by owner`), skip a card not `open` (rejected/superseded/approved by hand) without
    stopping, else `approval_cas(open -> approved)`, repaint card, `set_batch_current`,
    `run_approval` (takes `poll_lock` itself). Judge (`work::batch_outcome`) on the card's child
    rows written since the card started: `codes_review|deploying|done` = clean; `failed|stale` or
    any other status = `WI #c failed: <note>`; `waiting_details|waiting_answer` = `WI #c waiting for
    an answer`; `waiting_key` = batch `paused` (see step 7e); approval back to `open` (start failure) = failed. A non-clean card stops the batch
    (`stopped`, `stop_reason`, summary with ▶️ Resume, one main line `⏸ <sprint>: หยุดรันทั้งหมดที่
    WI #P — <reason> · <#thread>`); later cards stay `open`. ⏹: `running -> stopping`, the running
    card finishes. `recover`: `running|stopping` -> `stopped` (`bot restarted`), repainted. Tests
    `    daily_work::batch_*`.
  One-thread mode (`[azdo] batch_sprint_one_thread` / `AZDO_BATCH_SPRINT_ONE_THREAD`, default true,
  [design](designs/work-sprint-one-thread.md)): `run_batch` holds `poll_lock` once and calls
  `run_batch_one_thread`: per `open` card `approval_cas(open -> approved)` + `Work::approval_run`
  (the read half of `run_approval`: parent + not-Done children, `restart_row`, comments,
  `GroupEdit` with the ✏️ edit; a read failure puts the card back to `open` and lists it), then ONE
  `run_parent_batch(runs, "sprint", Some(stop))` (step 3b: one thread, one branch, a commit per
  parent, one `--no-ff` merge, one wrapper commit). `stop` reads the batch row before each parent
  (`status != running`): the current parent finishes, later parents are not started (their card goes
  back to `open`, ▶️ Resume runs them), committed ones still merge. Per card `batch_outcome` on its
  child rows: a failed/parked card is dropped (listed in the main-channel summary
  `✅ <sprint>: k/n cards merged in one thread · <#thread>` with `⚠️ Not merged: <reason>`), the
  batch ends `done`; `stopped` only on ⏹ or when no card committed. Key false = the per-card loop
  above, unchanged. Tests `daily_work::batch::one_thread_*`; the per-card tests use
  `per_card_cfg` (key false).

- The automatic loop keeps its rule: `AZDO_AUTO_STATES` only, `AZDO_AUTO_CREATOR`, one run per
  `rev`. D4: it skips a target on an `open` approval card (`Store::open_approval_children`, INFO
  `work: card skipped` reason `pending owner approval`) or whose row has a `group_id` (reason
  `owner group`). The forced-restart sweep (`poll_now`, `order_forced`) is gone; `poll_at(true, ..)`
  only skips work hours, settle and rank.
- `!clear` inside a card's thread (`WI-<id>`, or any thread a row's `thread_id` names) forgets
  that card (`Work::reset_thread` -> `Store::forget_thread`, owner 2026-11-20): the row is
  deleted, so the next poll reads the card as new and opens a fresh thread. Nothing is written
  to Azure DevOps; another thread's rows stay. The kept-thread reply adds
  `🧾 ลืมการ์ด WI-<id> ด้วย — รอบ poll ถัดไปจะเริ่มงานนี้ใหม่ในเธรดใหม่`
  (`clear::card_forgotten_text`, [progress](progress.md#clear)). Tests
  `commands::clear_in_a_work_thread_forgets_the_card`,
  `daily_work::a_cleared_thread_forgets_its_card`; smoke S8.34.

## Flow
1. `run_loop`: waits for `Work`, runs `recover()`; AzDO not configured = `work: poll loop off`,
   return. Else every `AZDO_POLL_SECONDS` while poll is on: `poll_at(false, ..)`.
2. `poll_at`: skips when not configured, `AZDO_REPO_PATH` empty, outside work hours (unless forced)
   or a poll is running. `fetch_work_plan`; auth failure posts `🔑 Azure DevOps: ...` to main once
   until a poll succeeds. Then `watch_reviews` (step 9), then the auto cards. The ids both watchers
   ran this poll go to `auto_groups(.., handled)`, which skips them (`work: card skipped`, reason
   `a watcher already ran it this poll`): a forced poll runs a card at most once (ROADMAP §1 P2).
3. Per parent (W17, [work-auto-batch](designs/work-auto-batch.md) D1): `auto_groups` builds
   `ApprovalGroup`s with `approval::auto_parent_groups` (same grouping as `approval_groups`): a
   card of mine that passes the auto rule (`pick(cfg, c, false)` = `in_auto_state` (state in
   `auto_states`) + `creator_allowed` (`System.CreatedBy` uniqueName = `auto_creator`, empty config
   = anyone)) and has children heads a group of its children not in `done_state` /
   `code_review_state` (the children's own state is not filtered); any other card of mine must pass
   the rule itself and is listed under its parent, or is its own one-target group without one. All
   children closed = the card is skipped (INFO `work: card skipped, every child is closed`). Per
   child, in id order: skipped when on an open approval card, when its row belongs to an approved
   `!work now` group (`row.group_id` with `store.approved_for(group)` Some; automatic rows carry
   `group_id` too), when not `needs_auto` (no row, or a row `stale`/`failed` whose AzDO `rev`
   changed), when a watcher ran it this poll, or by the empty-card skip (step 5b). A parent with no
   child left is skipped. Each selected parent = one `run_group` (`Work::work_parent`: rows upserted
   with `group_id` = the parent, `GroupEdit::default()`, approval 0, no owner edit; INFO `work: auto
   group picked` with `source="auto"`), so its children share one thread `WI-<P>`, one turn, one
   branch, one commit and one sha (step 5g). Code Review / Impediment rounds of those rows use
   `rerun_group` (no approved row = `GroupEdit::default()`).
3b. Parent batch (W18, design D4-D6; `[azdo] batch_parents` / `AZDO_BATCH_PARENTS`, default true):
   when 2+ parents are ready after rank and the cap, `auto_groups` builds one `Run` per parent
   (`Work::auto_targets`, same rows as `work_parent`) and calls `Work::run_parent_batch` instead of
   one `run_group` each; one parent = plain `run_group`; key off = one `run_group` per parent.
   Signature `run_parent_batch(runs, source, stop)`: `source` (`auto` | `sprint`) is a log field;
   `stop` (None for the poll) is polled before each parent and returns the never-started parents.
   The `!work now` sprint batch calls it too (one-thread mode, see the sprint batch bullet).
   Steps: one `sync_workspace`; one thread `[WI-<P1> +<n-1>][<backend>]` (`thread_of(head, ids,
   title)`), every row `thread_id` = it, `group_id` = its own parent; `cut_branch` once from
   `origin/<base>` named from P1 (clean-tree check first). Per parent in rank order (INFO `work:
   parent batch parent` k/n): `open_parent` (triage per parent, head + details file, In Progress)
   then `implement(run, .., batch=Some(earlier))` — the prompt gets `prompt::batch_note(earlier)`
   (`<batch_context>`: the earlier parents' committed work is finished, do not revert it), no
   sync-docs turn, a local commit with the parent's normal subject and `#P #c..` body
   (`commit_with_hooks`, hook-fix rounds apply), its diff posted. `Step::Dropped` (timeout, error,
   no change, gate park, commit failure, triage NOT_READY): rows failed/parked as in a single run,
   then `git::discard_uncommitted(repo, branch)` (`switch -f <branch>`, `reset --hard HEAD`, `clean
   -fd`: earlier commits kept; INFO `work: parent batch dropped`); a gate park or already-done
   claim in a batch never runs `discard_to` itself. A failed reset = ERROR `work: parent batch
   reset failed`, every later parent `failed` note `batch reset: ..`, committed parents still
   merge. No commit at all: `discard_to` deletes the branch, `⚠️ ไม่มี parent ไหนในชุดนี้ได้ commit`,
   no push, no merge (INFO `work: parent batch done, nothing committed`). Else one sync-docs turn
   (`sync_docs_turn` key) committed as `docs: sync docs (WI P1, P2)` (no `#`) (`batch_docs_commit`; no
   change = no commit; commit failure = ERROR `work: docs commit failed`, docs dropped, merge goes
   on), one `push_and_merge` with trailer `#P1 #c.. #P2 #c..` (committed parents only), then
   `Work::land` per committed parent: `deploying` (sha = merge commit, note = 7-char merge sha) or Code Review when the gate
   is off. One summary line (`### 🚀 merge เข้า ..` / `### 🔍 ส่งรีวิวแล้ว ..` + `⚠️ parent ที่ไม่ได้
   merge` list); INFO `work: parent batch start|done`. A merge conflict fails every committed row.
   Impediment / waiting rounds stay per parent (`rerun_group(parent)`, the stored batch thread,
   own branch and merge). `poll_lock` is held for the whole batch, together with the `common::busy` hold `work-card` (`poll_at`, `run_approval`, `run_batch`) so the update swap and idle restart wait (incident 2026-12-11 WI-403794: killed between sync-docs and commit). Tests
   `daily_work::two_parents_in_one_poll_run_as_one_batch`,
   `a_failed_second_parent_is_dropped_and_the_first_still_merges`,
   `a_batch_whose_parents_all_fail_merges_and_pushes_nothing`,
   `batch_parents_off_runs_each_parent_on_its_own`,
   `a_batch_thread_is_deleted_only_once_every_row_sharing_it_is_done`.
4. Settle (D2): per parent the open child id set must stay unchanged `AZDO_SETTLE_SECONDS` (or the
   parent is `AZDO_SETTLE_MAX_SECONDS` old); `0` = off; a solo group (no parent) does not settle.
   Forced polls skip it. Rank: 2+ ready parents get one rank turn over the parent items (`WI-<id>`
   per line, exact permutation, else AzDO order); forced polls skip it. At most
   `AZDO_MAX_CARDS_PER_POLL` **parents** per poll, the rest wait for the next poll.
5. `run_card` (one card at a time: every call — `watch_reviews`, `watch_waits`, `auto_groups`
   — runs inside the poll's `poll_lock`; the separate `impl_lock` was dropped 2026-11-23, ROADMAP
   §1 P3, as it was only ever taken under `poll_lock` and never blocked anything). Step 0 (ROADMAP3
   M4, 2026-11-24; `sync_wrapper_repos`): `git::sync_workspace(workspace, repo_path)` in
   `spawn_blocking` before the thread opens — the repos = the workspace dir itself when it is a git
   repo, its depth-1 dirs holding `.git` (sorted), `repo_path`, each once (`git::workspace_repos`);
   per repo `git fetch --prune origin`, then only with a clean tree (`is_clean`) and an upstream
   (`rev-parse --abbrev-ref @{u}`) `git pull --ff-only`; never `reset`/`stash`/`checkout`. One
   thread line after the thread exists (after turn 0's echo, before triage): `🔄 sync: api ⚠ dirty
   (fetch only) · cpp ✓ pull · clone ❌ <git error>` (`SyncReport::cell`, dir basename; notes `dirty`,
   `no upstream`, or the failing call's error). A repo that cannot be pulled is reported, never
   fixed; the card goes on. Then the thread is opened like the dashboard's
   `My Computer` button (ROADMAP3 M2, 2026-11-24; `card_job::open_repo_thread`, shared with
   `explorer::open_thread`): `WorkHost::ping_new_thread` (the backend's pre-open ping, `LiveHost`
   -> `jobs.ping_new_thread`; test hosts return `""`), ⏳ `กำลังเปิด thread: <label>` embed in
   main, thread created on it, embed deleted; no starter message (`📋 WI #42` is gone). A failed
   ping or a refused create posts one ❌ line in main and the card is `failed` with note `could not
   open a Discord thread`. The thread is a card thread (`card_job::bind`): mode Direct and
   workspace `in_place`, locked (owner 2026-12-09; [orchestrator Workspace](orchestrator.md#workspace)).
   Thread (reused when the row has one) named
   `[WI-<id>][<backend label>][<session>]` — the id, never
   the title (owner 2026-11-20); label = `thread_naming::label` of the backend before `:`
   (`anvil:<profile>` -> `Anvil`). Backend pinned to `AZDO_BACKEND` + pending repo =
   `Work::workspace_path` (`docs_path` when set, else `repo_path`; the one resolver, also the
   status card's `workspace` line and the `<repository>` cwd note). Turn 0 (new thread only) =
   `dispatch::repo_instruction_prompt(workspace)`, the exact `My Computer` turn (UI language), awaited
   with `rank_timeout`; its reply is posted ONCE: on the job path (`start_job` Some) the job itself posts it
   (`Work::turn_posted` returns `posted=true`, the work loop does not `say` it again; the implement reply's
   `SAENGHARNESS_ALREADY_DONE` marker line stays visible in that post), on the fallback `host.run` path the work loop
   posts it via `say` (marker stripped by `strip_already_done`); a failed/timed-out turn = WARN `work: workspace turn
   failed` and the card continues. Then triage, then implement. Every turn first posts the prompt the bot sends (`AZDO_SHOW_PROMPT`): one caption line
   (`prompt::echo`: 🤖 **prompt ที่ระบบส่งให้ LLM** — ไฟล์ `prompt.md` แนบมา) with the whole prompt as the
   `prompt.md` attachment — never inline, no code fence, no 1500-char cut (ROADMAP3 M3, 2026-11-24;
   the inline copy filled the thread and hid the replies) — so the thread reads like an
   owner turn with the bot in the sender's seat. Round 0 posts the header lines only (`### 📋
   Azure DevOps <type> #id`, title, state, URL, the start line) with `WI-<id>-details.txt`
   attached (D7, 2026-11-29): `prompt::details_file(parent, parent comments, [(card, comments)])`,
   or the card alone without a parent — type/state/assigned/priority/iteration/tags, description,
   repro steps, acceptance criteria, system info and every comment, parent first, no cut. No
   card text inline (test `daily_work::the_thread_is_named_after_the_card_id_and_attaches_the_card_details`).
   Later rounds post the header only.
   Reads the card (`fetch_by_ids([id])`, failure = stored card, WARN), its parent and the comments
   of both (comments failure = empty + WARN).
5g. Group run (W2, design G4; `run_group`): `run_card` and `run_group` are thin entry points into
   one step loop `Work::run(Run)`; a `Run` has a head card, its targets (`Target {item, comments,
   attempts}`) and an optional `GroupEdit` (approval id + the owner's `title`/`instructions`). One
   card = head = the card, one target, no group. A group: head = parent P, targets = the not-Done
   children (P itself for a solo group). Differences in the shared loop: every target row gets the
   same thread (`thread_of(head, ids)`, named `WI-<P>`), branch and sha; no triage (D3); head
   `### 📋 WI #P <title>` + type/state/url, one `• WI #c <title> · <state>` line per target, the
   owner's edited title and instructions (D7: no AzDO detail text inline), `WI-<P>-details.txt` =
   `details_file(P, P comments, targets)` (parent section = type/state/title and `parent: title only`
   when `prompt::parent_title_only(targets)`, see Prompts); In Progress on every target before the branch (any
   failure = ERROR `work: group state write failed` with `written=[..]`, every target `failed` with
   note `state -> <state> on WI #c: ...; already <state> (no rollback): WI #a, ..`, no code turn;
   the children written before the failure keep In Progress, WN.W2.2); branch from P (type `branch_type_for(P type)`, ticket
   `ticket_for(P)`, `{title}` slug = edited title else P title: `build_branch_name(.., title,
   slug, ..)`); prompt `prompt::group_prompt`; commit subject from the edited title else P title,
   body = each target url + `branch ... · backend ...` (no `#id`: [Merge links](#merge-links)); Code Review on every target — a failure fails only that
   row, the others go `codes_review`; the `🔍 ส่งรีวิวแล้ว` message adds `child ที่ส่งรีวิวแล้ว: WI #a,
   ..` (succeeded only) and a separate `⚠️ ไม่ได้ส่งรีวิว (...): WI #b` line names the failed ones
   (WN.W2.2). Commit/push/merge/diff/timeout failures fail every target. G4 order: `run_approval`
   runs the workspace sync (`Work::sync_workspace`) BEFORE `restart_row` and hands the reports in
   `Run.synced`, so `run` does not sync twice (test
   `an_approved_group_syncs_the_workspace_before_restarting_its_rows`: `work: workspace synced`
   logs before `work: forced restart, new thread`). Tests `daily_work::an_approved_group_runs_once_and_writes_only_to_its_open_children` (T11,
   T20b), `the_owner_edit_names_the_commit_and_reaches_the_prompt` (T12),
   `a_solo_group_writes_to_the_card_itself` (T16),
   `a_code_review_write_failure_fails_only_that_child` (T17, plus the sent-for-review lines),
   `an_in_progress_write_failure_fails_every_target_before_any_turn`,
   `an_in_progress_write_failure_names_the_children_already_written`.
5b. Detail triage (owner 2026-11-20, `AZDO_ASSESS_DETAILS`): in the automatic poll
   (`auto_groups`, owner 2026-12-09) a child whose card and parent have no text at all (fields,
   then comments, read only when every field is empty; `has_any_details`) is skipped before any
   row, thread, AzDO write or turn: INFO `work: card skipped reason="no details yet" id= parent=`;
   every later poll checks it again and runs it once any detail appears. A comment read error does
   not skip (WARN `work: comments unreadable` with `next=`). The run's own check (`details_ready`)
   still parks an empty card as `waiting_details` without a turn on the other paths (a resumed
   `watch_waits` row, a comment read that failed in the poll). Otherwise one assessment turn asks
   whether the card says
   enough to change code (`READY` / `NOT_READY: <what is missing>`); `NOT_READY` parks it the same
   way and posts `⏳ WI #id ยังไม่เริ่มแก้โค้ด — <reason>`, nothing is written to AzDO. An automatic
   parent run (W17 D3, `Work::group_details_ready`, `GroupEdit.approval == 0`) runs ONE assessment
   in its thread over the parent and all its selected children (`prompt::assess_prompt(parent,
   None, parent comments, [], children)`: `<child_work_items>` judged together); `NOT_READY` parks
   every child of that parent as `waiting_details` with the reason, other parents go on (test
   `a_not_ready_assessment_parks_every_child_of_the_parent`). An approved `!work now` group skips
   the triage (D3 of work-now-approval). A parked
   card is looked at again on a later poll (see step 9b). A resumed round (`attempts > 0`) or a
   turn answering an owner gate skips the triage.
6. `PATCH` the state to `in_progress_state`. Working tree must be clean. Branch name picked,
   `git fetch origin <base>` + `git switch --create <name> origin/<base>`, posts
   `🌿 ตัด branch ...`. Re-checks the current branch (moved = `failed`).
7. Implementation turn (`AZDO_IMPL_TIMEOUT_S`, no plan step); then `git add -A` + commit. Subject
   = `commit_subject_format` ([Commit subject](#commit-subject)), body card url
   + `branch <name> · backend <key>` (no `#id`: [Merge links](#merge-links)). No change in the tree = `failed`.
7a. Hook fix round (ROADMAP3 M1, 2026-11-24): the target repo's own hooks run on that commit
   (`pre-commit`, `commit-msg`); a rejection posts `🔁 hook ปฏิเสธ \`git commit\` — ให้ LLM แก้ (รอบ
   n/m)` and runs one fix turn (`prompt::hook_fix_prompt`: the hook's output, "fix the cause in the
   tree, do not commit, reply when done"), then `git add --all` + commit again; up to
   `commit_fix_rounds` turns (default 1, 0 = fail at once). Spent, or the fix turn failed =
   `failed`, note `commit: <hook's first line>` (the `git commit failed:` prefix dropped). The bot
   never emulates a hook: the repo's hook stays the judge.
7b. The turn has blanket permission and decides everything it can by itself (prompt rule
   [`AUTONOMY_RULE`](daily-work.md#prompts)). When it truly cannot decide, its reply ends with one
   `SAENGHARNESS_GATE {json}` line: the partial work is dropped (`git switch -f <base>`, `reset --hard`,
   `clean -fd`, the local branch deleted — it was never pushed), the question is posted in the card's
   thread (`🙋 ต้องรอคำตอบจากเจ้าของ`) and the row becomes `waiting_answer` with the gate JSON in
   `note` (`msg` = the question's message id). Nothing is committed or written to AzDO then.
7e. Auth failure (docs/designs/llm-auth-expired.md D4): a turn whose reply starts with
   `auth_alert::AUTH_MARK` (`🔑 [auth] `, the provider is the first word after it) does not fail the card:
   `Work::park_for_key` sets every target row `waiting_key`, `note` = provider (WARN `work: card waiting
   for a key`, `next=!key <provider>`); branch, uncommitted edits and session stay: the resume (`Work::resume_branch`) `git switch`es to the row's `branch_name` instead of `cut_branch` (a missing branch falls back to a new one, WARN `work: key-wait branch not resumed`). `watch_waits` resumes the row (same path as
   `waiting_details`) once `auth_alert::global().is_clear(provider)` (a saved key); after a restart the flag
   is gone, so it retries once per poll and parks again if the key still fails. `recover` leaves
   `waiting_key` alone. A sprint batch (per-card mode) goes `paused` (`stop_reason` = the provider, `Work::pause_batch`; the summary says `🔑 Waiting for the <provider> key` and keeps ⏹, which turns it `stopped`), the next card is not started; after each poll `Work::resume_paused`
   sets it `running` and `run_batch` continues with the next open card once the waiting row is clean
   (`stopped` if it failed or parked again; stays paused while `waiting_key`). One-thread batch (`run_parent_batch`): later parents are not started (they stay `open`, as after ⏹), committed ones still merge, the batch stops with `waiting for key <provider>` (test `batch::batch_one_thread_auth_stops_later_parents`). Tests `daily_work::auth_failure_parks_card_waiting_key`,
   `waiting_key_resumes_after_key_saved`, `recover_keeps_waiting_key`, `batch_pauses_on_auth_and_resumes`.
7d. Sync-docs turn (W12, owner 2026-12-09; `[azdo] sync_docs_turn` / `AZDO_SYNC_DOCS_TURN`, default
   true): after the implementation turn and its gate loop, only once the empty-diff check (7c)
   passed, `Work::sync_docs_turn` posts `📚 ส่ง sync-docs ให้ LLM อัปเดต docs ก่อน commit` and runs
   one `self.turn(sync_docs::PROMPT, thread, impl_timeout)` on the card branch; its reply is posted
   (`SAENGHARNESS_ALREADY_DONE` lines stripped). Then `git::diff_report` is re-read so the commit,
   the `stat` and the posted diff include the docs; INFO `work: sync-docs turn done` (`id`, `branch`,
   `files_before`, `files_after`). Not fatal: a timeout / dropped job (None), an error result
   (`kill_job::is_error_result`) or a `SAENGHARNESS_GATE` reply logs WARN `work: sync-docs turn
   failed|skipped` (`id`, `branch`, `reason`, `next="commit continues with the code change"`), posts
   `⚠️ sync-docs ไม่สำเร็จ (<reason>)`, no gate auto-answer, and the commit takes whatever the tree
   holds (partial docs kept). A group run does one sync-docs turn, not one per child. Tests
   `daily_work::the_sync_docs_turn_runs_before_the_commit_and_its_docs_ride_in_it`,
   `the_sync_docs_turn_off_sends_no_sync_docs_prompt`,
   `a_failed_sync_docs_turn_warns_and_the_card_still_commits`, `no_code_change_runs_no_sync_docs_turn`;
   `cfg_with` in `crates/bot/tests/daily_work.rs` sets it false so other tests keep one turn per card.
7c. Empty diff (design `docs/designs/work-card-scope-and-already-fixed.md` B). The reply is posted
   with every `SAENGHARNESS_ALREADY_DONE` line stripped. No file changed and no valid marker
   (`prompt::parse_already_done`: last line with a 7..40 hex `commit` wins): `⚠️ จบงานแล้วแต่ไม่มีไฟล์
   เปลี่ยน`, every row `failed` note `no changes in working tree`, no AzDO write. With a marker,
   `git::verify_on_base(repo, sha, base)` (`fetch origin <base>`, `rev-parse --verify
   <sha>^{commit}`, `merge-base --is-ancestor <sha> origin/<base>`; returns full sha + subject).
   Rejected: WARN `work: already-done claim rejected`, thread line naming the reason, then the same
   failure. Verified (`Work::already_done`): `git::discard_to` drops the unused branch (WARN
   `work: already-done cleanup failed`), every target (`run.targets`: the children, the parent only
   as the sole card) gets `azdo::Azdo::add_comment` (`POST wit/workItems/{id}/comments`, body
   `{"text"}`; failure = ERROR `work: already-done comment failed`, thread warning, link + state
   still run), then `Work::link_and_review` — the same `code_review_state` + row
   bookkeeping step 8 uses — with the short sha and row note `already fixed in <short sha>`. Thread
   line `✅ งานนี้มีอยู่แล้วใน <base> (<sha> <subject>) — ใส่ commit ใน child แล้วส่ง <state>` (names in backticks);
   INFO `work: already done`. Tests `a_verified_already_done_claim_sends_the_children_to_code_review`,
   `an_already_done_claim_off_the_base_branch_fails_the_card`,
   `an_empty_diff_without_a_claim_fails_as_before`.
8. `git push -u origin <branch>`, `git switch -C <base> origin/<base>`, `merge --no-ff` (message
   `Merge branch '<name>'`, blank line, the mention line), `push origin <base>`; then the
   state to `code_review_state` (no link write: [Merge links](#merge-links)). Status `codes_review` with
   `sha`/`attempts`/`last_comment_id` and the `rev` read back after the state write (the review
   watermark) stored; posts `### 🔍 ส่งรีวิวแล้ว — WI #id` + `--stat` + the
   diff (inline up to 1500 chars, else a file attachment). `Work::link_and_review` =
   `send_to_review` (state PATCH, rev re-read) + the row bookkeeping.
8b. Deploy gate (`deploy_pipeline_id` > 0, [design](designs/work-deploy-gate.md)): after the merge
   `arm_deploy` sets every target row `deploying` (`sha` = the MERGE commit, not the card commit: `git::merge_into_base` rebases the card onto
   origin/<base>, so the pre-rebase head is on no base build and `deploy_builds` would match nothing; `note` =
   7-char merge sha, `attempts`/`last_comment_id` as step 8), INFO `work: deploy armed`, thread message
   `### 🚀 merge เข้า <base> แล้ว — รอ CI stage "<stage>" ก่อนส่งรีวิว — WI #id` + stat + diff; the card
   stays `In Progress`; the next card may start at once. v2 ([decouple design](designs/work-deploy-decouple.md)):
   `run_loop` spawns `Work::deploy_loop` (INFO `work: deploy loop start secs=`), which calls
   `Work::deploy_tick` every `deploy_poll_seconds` (min 10) at any hour under its own
   `deploy_lock`, never `poll_lock`; `poll_at` no longer runs it, so a long card or batch never
   starves it. `watch_deploys`: rows grouped by `sha`; ONE
   `Azdo::builds_for(definition, base, minTime)` per tick (`GET _apis/build/builds?definitions=..
   &branchName=refs/heads/<base>&minTime=<oldest arm time - 1 day>&queryOrder=queueTimeDescending
   &$top=50`); `deploy_builds` = every build whose `sourceVersion` has the sha as ancestor
   (`git::is_ancestor`, one `git::fetch_origin` per tick when git cannot answer), newest first, no
   cap; stages are read oldest (own) build first with `Azdo::build_stage` (`GET
   _apis/build/builds/<id>/timeline`, first record type with a match in order Stage, Phase, Job,
   Task — a CD step is usually a Task — `name`/`identifier` = `deploy_stage` trimmed, any case; one
   read per build per tick, stops at the first green, at most `DEPLOY_STAGE_READS` = 5 uncached
   reads per sha per tick; a build not read counts as running). A build whose stage or run is
   `completed` is cached on the worker (`deploy_stages`, keyed by its listed `status/result` so a
   re-run reads again; dropped when the build leaves the list). Stage not in the timeline: WARN
   `work: deploy stage not found build= stage= records=<type:name,..>` once per build (check
   `[azdo] deploy_stage`). Pure `work::deploy_verdict` decides (owner 2026-12-09: wait until
   green; no fail, no timeout, no re-run): Pass = the stage `succeeded` on ANY containing build
   (own or someone else's later build; a later failure does not undo it); else Wait, forever. The
   only exits of a `deploying` row: a green containing build, or `!work deploy <id>`. A restart keeps `deploying` rows
   (`recover` fails only `implementing`); the first `deploy_tick` after boot passes them on a green
   build that ended while the bot was down; test
   `daily_work::deploy_row_survives_restart_recover_then_passes_on_green_build`. Pure
   `work::deploy_failures` lists the containing builds that ended failed (stage completed and not
   canceled/skipped, or no stage record and build result `failed`), oldest first, each with the
   culprit of the oldest failed one: own (oldest containing) build = `this card`, else
   `broken after WI #<id> (sha <9 chars>)` (`Work::blame`: the row whose `sha` prefixes that
   `sourceVersion`) or `broken after sha <9>`. On Wait, `Work::deploy_build_failed` reports each
   once per `(sha, build)` (`deploy_failed_seen` set, in memory, cleared by `forget_deploy` on
   pass or re-arm): INFO `work: deploy build failed, waiting ids= sha= build= result= blame=`, thread
   `⚠️ CI stage "<stage>" failed in build <id> (`<result>` · <blame>)` + commit + build URL
   (`{org}/{project}/_build/results?buildId=<id>`) + `The card keeps waiting for a green build
   with this commit, or `!work deploy <id>``; the row stays `deploying`, cards untouched. Pass: `deploy_review` =
   `send_to_review` with `review_fields` on bug children (`prompt::is_bug` on the row's type), one
   `Azdo::set_review` PATCH per child, rows `codes_review` (rev read back, note cleared), thread
   `### 🔍 ส่งรีวิวแล้ว — WI #a, WI #b` + build link; one build moving 2+ cards in one tick also
   posts `🚀 build <id>: WI #a, #b, #c → <code_review_state>` in the main channel (INFO
   `work: deploy batch moved`). Then, with `deploy_cancel_after_pass = true`
   ([cancel design](designs/work-deploy-cancel.md)), `Work::deploy_cancel` cancels the passing
   build once per process (`deploy_cancelled` set) when it is the rows' own build
   (`work::own_build`: `sourceVersion` starts with the row `note` = merge sha, any case) and its
   status is not `completed`: `Azdo::cancel_build` = `PATCH _apis/build/builds/<id>`
   `{"status":"cancelling"}`; ok: INFO `work: deploy build cancelled` + thread `🛑 build <id>
   cancelled after <deploy_stage> passed`; error: WARN `work: deploy cancel failed` (`next=`), no
   retry, 401/403 posts the 🔑 notice; not own/completed: INFO `work: deploy cancel skipped`.
   The build re-run (retry) feature and both deploy timeout keys (running and queue) were
   removed (owner 2026-12-09; [retry design](designs/work-deploy-retry.md) superseded).
   Wait: INFO `work: deploy wait` only when the `builds=<id>/<status>/<state:result>,..` string
   changes. Timeline read error: WARN `work: builds read failed`, that build counts as running
   (401/403 also posts the one 🔑 notice). Gate turned off with rows still `deploying`: next tick
   sends them to review. Recover
   leaves `deploying` rows alone. `SAENGHARNESS_ALREADY_DONE` keeps the direct Code Review write.
   Tests `daily_work::deploy_*` (v2: `deploy_v2_*`).
8c. Wrapper commit ([design](designs/work-wrapper-commit.md), `commit_wrapper`): once per run (card,
   group; a parent batch once after its land loop) after the code merge and `land`,
   `Work::commit_wrapper` commits the wrapper repo (`docs_path`) files the run's session wrote:
   `<session>/write_ledger.jsonl` entries (root compared case-insensitively, slashes normalized,
   `stamp` >= run start) intersected with `git status --porcelain --untracked-files=all` of the
   wrapper (`work/wrapper.rs`). Skipped when `docs_path` is empty or equals `repo_path`, no
   file qualifies, or the key is off. Then `git pull --rebase --autostash`, `git add -- <files>` +
   commit (`commit_with_hooks` path, one hook-fix round), plain `git push`. Subject
   `docs(WI-<P>): <title>` (batch: `docs(WI-<P1> +<n-1>): <title>`), body `#P #c..` + `code merge
   <sha9>`. Thread: `📝 wrapper: <sha7> · <n> files pushed`; changed files the card did not write:
   `⚠️ wrapper files not committed (not written by this card): a, b`; pull/commit/push failure:
   `⚠️ wrapper <step> failed (the code is merged)` + WARN `work: wrapper push failed next=...`;
   never undoes the merge. INFO `work: wrapper commit id= files= sha=` / `work: wrapper commit
   skipped reason=`. Shell-only edits are not in the ledger and stay uncommitted. Tests
   `daily_work::wrapper::*`, `work_wrapper`.
   After-turn case (owner 2026-12-11): an owner-typed turn (`TurnKind::Owner`, no error) that ends
   in a card thread (`sessions.is_card`) runs `Work::commit_wrapper_after_owner_turn(thread,
   turn_start_nanos)` in a background task under `busy::hold("work-card")` (`jobs.rs`, hook
   `jobs::set_work`). Ledger entries older than the turn's start are ignored; same key
   `commit_wrapper`. Skipped (INFO `work: wrapper commit skipped reason="card not merged"`) while any
   thread row is not `deploying`/`codes_review`/`done`. Subject/body come from `thread_rows`.
9. `watch_reviews` (every poll, `fetch_by_ids([id])` only, never WIQL): `done_state` (or Closed) =
   `done`, one notice; `impediment_states` with nothing written since the card went to
   `Code Review` (`rev` <= the stored review watermark and no comment `id` > `last_comment_id`) =
   WARN-free INFO `work: impediment without new content, waiting` and the poll looks again, no turn
   spent (owner 2026-11-20: the reviewer may still be writing). With new content: `run_card` again
   (fresh branch cut from the base after the merge, same commit/push/merge/link/state path) carrying
   only the fresh comments in `<card_comments>` plus a `<review_feedback>` block, `attempts += 1`,
   back to `codes_review`; at `max_attempts` = `failed` with a thread notice. Anything else: stay.
   Group rows (`group_id` set, G6) are judged the same per child, then: a Done child = row `done`,
   no per-child notice. A group is finished when no row of it is still active (every row `done`,
   `failed` or `stale`) and at least one is `done`; checked when a child turns Done or one hits its
   attempts cap. All `done`: one notice `✅ WI #P: child ทุกใบ Done แล้ว — จบงานนี้`; some
   failed: one notice `⚠️ WI #P: child ที่เหลือ Done แล้ว — ไม่สำเร็จ: WI #c, ..` (INFO `work: group
   done` with `failed`; test `a_failed_child_does_not_block_the_group_notice`). The Impediment children with new content in
   one poll get ONE fix round (`rerun_group`: re-reads P + its comments, reuses the newest
   `approved` approval's edit via `Store::approved_for`; INFO `work: group fix round`) in the stored
   thread with only those children as targets, `attempts` +1 and the cap per child. Tests
   `an_impediment_on_one_child_runs_one_round_on_that_child_only` (T13),
   `an_impediment_on_two_children_in_one_poll_runs_one_round` (T14),
   `the_last_child_done_posts_one_group_notice` (T15),
   `a_group_fix_round_skips_the_child_at_its_attempts_cap` (a child past `max_attempts` is `failed`
   with note `impediment attempts exhausted` and the thread notice; the round targets the rest),
   `a_group_fix_round_posts_no_comment_text_inline` (D7: the new comment reaches the prompt only).
   Thread delete (W13, owner 2026-12-09; `[azdo] delete_thread_on_done` /
   `AZDO_DELETE_THREAD_ON_DONE`, default true): `Work::delete_done_thread` runs `Out::delete_channel`
   on a single card's `row.thread_id` once it turns Done, and on a group's thread only when the
   group notice fires, every row shares that thread and every row is `done` (a `failed`/`stale`
   child keeps the thread and the `⚠️` notice there: INFO skipped `reason="group has failed/stale
   children"`, test `a_group_with_a_failed_child_keeps_its_thread`). Never main, never a row with no thread;
   W18 D5: any thread is deleted only when every row holding it (`Store::thread_rows`) is `done`
   (a batch thread shared by several parents; INFO `work: thread still shared by open rows`).
   skip = INFO `work: thread delete skipped` (`reason` `key off` | `no thread` | `main channel` |
   `rows sharing the thread are not done`).
   Deleted = INFO `work: thread deleted` (ids, thread) and the Done line / group notice goes to the
   main channel instead; failed = WARN `work: thread delete failed` (`next="thread left in place"`),
   the line goes to the thread, the row stays `done`. Code Review and every Impediment fix round
   keep the thread (fix turns keep the session). Known gaps: `thread_id` stays on the row (`Patch`
   cannot clear a column); no running-job check (`WorkHost` has no such hook); no
   `end_memory_session` (Work has no jobs handle). Tests `a_done_card_deletes_its_thread`,
   `the_delete_key_off_keeps_the_thread`, `a_failed_thread_delete_still_closes_the_card`,
   `an_impediment_fix_round_keeps_the_thread`, `the_last_child_done_posts_one_group_notice`.
9b. `watch_waits` (every poll, right after `watch_reviews`): a `waiting_details` card starts the
   loop again as soon as a comment newer than `last_comment_id` lands (an edited description comes
   as a new `rev` and a new day's poll); a `waiting_answer` card reads the card's thread
   (`Out::messages_after`, first non-bot message) and resumes the same card with the answer as an
   `<owner_answer>` block — a fresh branch is cut from the base, so the answer can change the plan.
   A card that reached `done_state` meanwhile is dropped. No creator check here (2026-11-22,
   ROADMAP §1 P2): a parked row exists only for a card the bot started, and `!work now` starts
   cards anyone wrote, so the old `creator_allowed` check stranded those for good. A group
   (`park_for_answer` parks every target with the same note) reads its thread once and resumes all
   its parked targets in one `rerun_group` (test `a_parked_group_resumes_once_on_the_owner_reply`,
   T18). A group child already at `done_state` when its group resumes: row `done` (no AzDO write,
   INFO `work: parked group child done`), and the resume round targets only the other children
   (test `a_parked_group_closes_a_done_child_and_resumes_the_rest`). Every child Done: no resume,
   no AzDO write, and the same one group notice as step 9 (`Work::group_done_notice`, shared with
   `watch_reviews`; a later poll finds no parked row, so it posts once; test
   `a_parked_group_with_every_child_done_posts_one_group_notice`, WN.W2.2).
10. Every turn runs as a normal job (`WorkHost::start_job`): the thread gets the same ⏳
   progress card, phases and usage bar as a message the owner sends, and the job posts its
   reply there. `is_error` or a job that ends without a result = the card `failed`. Timeout:
   a turn past its limit is killed (`WorkHost::kill_job`), card `failed`.
10b. Full auto (`AZDO_AUTO_ANSWER`, owner 2026-11-20): a `SAENGHARNESS_GATE` line does not park
   the card — the bot answers it itself with another turn on the same branch (prompt:
   `prompt::answer_prompt`, the question and its options, "decide it yourself, never ask
   again, start with `DECISION:`"), posts `🤔 LLM ถามกลับ — ระบบตัดสินใจเอง (รอบ n/3)` and
   carries on. Past 3 rounds, or with the key off, the card parks as `waiting_answer` and the
   owner's reply in the thread resumes it. An answer turn that errors stops the card.
11. Merge (design `designs/work-merge-conflict.md`): the card branch is rebased on `origin/<base>`
    first (`git::merge_into_base`; rewritten branch = `push --force-with-lease=<name>:<sha>`, own
    branch only; best effort: a rejected push, e.g. by a target-repo pre-push hook, logs warn
    `work: rebased branch push rejected` and the merge continues), then `merge --no-ff` + push; a rejected base push retries the rebase once. A real
    conflict stops the rebase: up to `conflict_fix_rounds` fix turns (`prompt::conflict_fix_prompt`),
    judged by git (no unmerged files, no markers) and `GIT_EDITOR=true git rebase --continue` (the
    repo's hooks run). Failure (turn error, markers, hook, rounds spent, dirty clone, other push/merge
    error): `rebase --abort`, clone back on the base branch, rows `failed` (note `merge: merge conflict:
    <files> (<reason>)` or `merge: ..`), the branch stays pushed at its old tip. A batch is one rebase.
    A card that already failed this way is not re-merged by the bot (no `!work merge`, owner
    2026-12-10): ask the LLM in the card's thread to rebase, fix and `merge --no-ff` the pushed
    branch; then set the AzDO state by hand (the store row stays `failed`).
12. Boot `recover()`: `implementing` rows become `failed` with a thread notice naming the branch;
    one notice per thread (a group's rows share it, naming `WI #P`; test
    `recover_posts_one_notice_per_thread`, T19).

## Statuses
`implementing`, `deploying` (deploy gate, step 8b), `codes_review`, `waiting_details`,
`waiting_answer`, `done`, `failed`, `stale` (`work::IMPLEMENTING` ...). `note` holds the reason, or the gate JSON for `waiting_answer`.
`RETRYABLE` = `stale`/`failed` (a changed `rev` starts them again), `STALEABLE` = `failed` (a card
missing from the assigned list); the two waiting statuses are picked up by `watch_waits`, not by
the `rev` rule. A group run (W2) moves every target row through the same statuses together,
except a Code Review write failure (that row alone `failed`) and per-child `done`/Impediment.
An In Progress write failure fails every row, while the children written before it stay In Progress
in AzDO (no rollback; their ids are in the note and the ERROR). A parked group whose every child is
Done ends with every row `done` and the one group notice.
Approval rows (`approval::OPEN` ...): `open`, `approved`, `rejected`, `superseded`, `empty`; every
one but `open` is final for a click (it repaints the stored status + `ℹ️ ตอบการ์ดนี้ไปแล้ว`);
`approved` goes back to `open` only on a failed re-read.

## State
- SQLite (`work::SCHEMA` + `AUTO_SCHEMA` + `APPROVAL_SCHEMA`, in `bot::MIGRATIONS`): `azdo_work_items`
  (one row per card: rev, status, thread, branch, note, sha, attempts, last_comment_id, `group_id` =
  the parent id of the approval that started it, NULL = automatic loop),
  `azdo_work_approvals(id, parent_id, child_ids JSON, channel_id, message_id, status open|approved|
  rejected|superseded|empty (terminal: approved, every child Done at re-read), title, instructions,
  created_at, updated_at)` (index `(parent_id, status)`;
  Store: `approval_open`, `open_approvals`, `open_approval_children`, `insert_approval`, `approval`,
  `set_approval_message`, `approval_cas`, `set_approval_edit`, `approved_for`, `group_rows`),
  `branch_seq(day, scope, seq)`,
  `azdo_work_batches(id, sprint_path, sprint_name, approval_ids JSON, lines, channel_id, message_id,
  status, current_approval, stop_reason, created_at, updated_at)` (`work::BATCH_SCHEMA`, the last
  `bot::MIGRATIONS` step; Store: `insert_batch`,
  `batch`, `batches_open`, `batches_with_status`, `set_batch_message`, `batch_cas`,
  `set_batch_current`),
  `work_state(id = 1, poll_enabled)` (unread since ROADMAP §5.3; the switch is `loop_switch` `work`).

## Settings (`[azdo]`, env-style `AZDO_*`)
- `org_url`, `project`, `pat`: required for polling (`configured()`); `team`: team for
  `@CurrentIteration` when `iteration_path` is empty; `iteration_path`: sprint path, e.g.
  `Proj\Sprint 1`; `assignee`: empty = `@Me` (the PAT's user); `api_version` default `7.1`;
  `http_timeout_s` default 30 (min 5).
- `repo_path`: git clone the bot works in (required); `repo_name`: repository name in the same org,
  used for commit URLs in Discord text (empty = none); `scope_path` default `apps/api` (only code the
  prompt allows changing, for a card `scope_map` does not match); `scope_map` default
  `frontend=apps/web;backend=apps/api` (`work::scope_for`: a key that is a whole tag of the card,
  any case, or a `[key]` in its title adds its path; several matches = every path in map order;
  a group run takes the union over the parent and targets (`work::scope_union`); empty = off);
  `base_branch` default `main`. `docs_path` (owner 2026-11-20): the
  wrapper repo that holds the project's own documents, when they sit outside `repo_path`. Since
  ROADMAP3 M2 it is the thread's workspace (`Work::workspace_path`): the thread's cwd, the folder
  turn 0 (`repo_instruction_prompt`) reads the root rules of, and the `<project_docs>` block only
  says the pages under `<docs_path>/docs/` naming the card's area are read before any change and
  that `<docs_path>` is read-only (empty = workspace is `repo_path`, no `<project_docs>` block).
- `auto_states` default `["New"]`: states that start a card; `auto_creator` default
  `""` (= any creator; set it to one account's e-mail); `in_progress_state` `In Progress`;
  `code_review_state` `Code Review`; `done_state` `Done`;  `impediment_states` `["Impediment"]`; `max_attempts` 3 (1..10).
- Deploy gate (step 8b): `deploy_pipeline_id` 0 (= off; AzDO build definition id), `deploy_stage`
  `Deploy Dev to Gitops Repo` (the timeline record name: the Stage's display name in the run
  view, not the step inside it), no timeout (a row waits until a green containing build or
  `!work deploy <id>`), `deploy_poll_seconds` 60 (watcher interval, 10..86400), `review_fields`
  `Custom.Fixedstatus=2-Ready to test;Custom.RootCauseValue=Coding Issue` (`ref=value;..`, bug
  children only, empty = state only), `deploy_cancel_after_pass` false (cancel the card's own
  build after the gate passes; PAT needs `Build (Read & execute)`). Gate on: the PAT needs
  `Build (Read)` too.
- `backend` default `anvil:opencode_glm53flash` (owner 2026-11-20: Anvil, provider `OpenCode Go
  (Subscription)`, model `GLM-5.3-Flash`; that provider declares no `efforts`, so there is no effort
  pick). Any `anvil:<profile>` works via `prompt_eval::canonical_backend`; the old `harness` reads
  as `anvil`; unknown name = `anvil`, WARN. `impl_timeout_s` 3600 (min 60); `rank_timeout_s` 300.
- `assess_details` default `true`: the detail triage turn before implementation (step 5b). `false`
  implements the card straight away.
- `commit_subject_format` default `{cc_type}({ticket}): {title}` ([Commit subject](#commit-subject));
  `commit_fix_rounds` default 1 (0..3): fix turns after a hook rejects the commit (step 7a).
- `conflict_fix_rounds` (`AZDO_CONFLICT_FIX_ROUNDS`) default 1 (0..3): fix turns on a rebase
  conflict before the merge (step 11); 0 = fail at once.
- `sync_wrapper_repos` default true (ROADMAP3 M4): fetch + ff-only pull of every workspace repo
  before each card (step 0); false = no git call and no `🔄 sync:` line.
- `commit_wrapper` default true: commit + push the card's wrapper files after the merge (step 8c);
  false = wrapper files stay uncommitted.
- `sync_docs_turn` default true (W12): one `sync_docs::PROMPT` turn after the implementation,
  before the commit (step 7d); false = no extra turn.
- `delete_thread_on_done` default true (W13): delete the card's thread once it is Done (step 9);
  false = the thread stays and gets the Done line.
- `batch_parents` default true (W18): one automatic poll's 2+ parents run as one batch (step 3b:
  one thread, session, branch, merge, push); false = one run per parent.
- `batch_sprint_one_thread` default true: `!work now` ▶️ Run all / Resume runs every open approval
  card through one `run_parent_batch` (step 3b; one thread, one merge commit); false = one
  `run_approval` per card, stopping at the first failed card.
- `!work now` summary pick (docs/designs/work-batch-pick.md): an `open` summary carries a
  multi-select of the open cards (`WI #<parent> <title> · <b> bug / <n>`, custom id
  `saengharness:work:batch:pick:<id>`), `▶️ Run all`, `🐞 Bug only (<sum>)` (`bugs`; only when
  0 < bugs < children) and `▶️ Run selected (<k>)` (`runsel`, disabled at 0). Columns
  `azdo_work_batches.selected` (JSON approval ids), `child_filter` (`bug`), `cards` (JSON, bug
  counts; migration `BATCH_PICK_SCHEMA`); cleared when the batch ends `done`/`stopped`. Bug only
  narrows each card's children by `prompt::is_bug`, except a card whose parent `is_bug`: it counts
  all its children as bugs and runs them all; a parent without a bug child stays `open`;
  after the run a card with non-bug children left goes back to `open` with `child_ids` = those
  (card repainted). Run all clears the pick. Cards past 25 are not in the select.
- `poll_seconds` 300 (60..86400); `max_cards_per_poll` 2 (1..20; caps parents per automatic poll,
  W17); `settle_seconds` 600
  (0..3600); `settle_max_seconds` 1800 (60..7200); `autostart` true.
- `work_hours` `08:30-18:00` (wrapping midnight allowed: after midnight counts as the previous day;
  unparsable = always open, WARN); `work_days` `0,1,2,3,4` (0 = Monday); `utc_offset_hours` 7 (local
  clock for hours and branch dates).
- Branch: `branch_format`, `branch_date_format`, `branch_default_type`, `branch_seq_scope`,
  `branch_seq_width`, `branch_title_slug_max`, `branch_type_map`, `ticket_regex`
  ([Branch names](#branch-names)).

## Branch names
- `branch_format` default `{type}/{ticket}-{date}{seq}`; tokens `{type} {ticket} {id} {date} {title}
  {seq}`.
- `{type}` from `branch_type_map` (default `Bug=fix;Issue=fix;Product Backlog Item=feature;User
  Story=feature;Feature=feature;Epic=feature;Task=feature`), else `branch_default_type` (`feature`).
- `{ticket}` = `ticket_regex` (default `\b(PBI-\d+(?:-\d+)+)\b`) on the title, then tags; bad regex
  = no match, WARN. No match = `WI-<id>` (`branch::ticket_for`, ROADMAP3 M1: INFO `work: ticket
  token fallback`; a `[Backend] แก้ไข …` title used to render `feature/2026112301`, which a
  `<type>/<topic>-<date><nn>` hook rejects). Not a config key: a topic is never empty.
- `{date}` strftime `branch_date_format` (default `%Y%m%d`; invalid = default, WARN). `{seq}`
  zero-padded to `branch_seq_width` (2, 1..6), counter per day and per `branch_seq_scope` (`type` =
  per type, `day` = shared). `{title}` slug (NFKD, ASCII), max `branch_title_slug_max` (40,
  8..120).
- Every `/` segment made a legal ref component; a name that exists locally or on `origin` takes the
  next seq (20 tries).
- Example: `feature/PBI-01-01-2026102301`; no ticket: `feature/WI-100001-2026112301`.

## Commit subject
- `prompt::commit_subject(format, branch_type, ticket, id, title)`: tokens `{cc_type}` (`{type}`
  as a Conventional Commits type: `feature` -> `feat`, others as is), `{type}`, `{ticket}` (same
  value as the branch's, `WI-<id>` fallback), `{id}`, `{title}` (trimmed, cut at
  `SUBJECT_TITLE_MAX` = 72 chars); unknown token renders empty; an empty render falls back to
  `WI #<id> <title>` (WARN `work: commit subject fallback`).
- Default `{cc_type}({ticket}): {title}` -> `feat(WI-100001): [Backend] แก้ไข …`, which passes a
  Conventional `commit-msg` hook (`feature` is a branch type but not a subject type). The
  pre-ROADMAP3 subject is one config edit: `commit_subject_format = "WI #{id} {title}"`.
- Body (not configurable): the card url, `branch <name> · backend <key>`. No `#id` mention since
  2026-12-11: only the merge message carries it ([Merge links](#merge-links); Azure Repos syntax
  `#<id>`, `AB#` is the GitHub-to-Boards one and does nothing on Azure Repos).

## Merge links
- Design [work-parent-link](designs/work-parent-link.md) (addendum 2026-12-11). A card must end with
  exactly one commit link: the `--no-ff` merge commit, linked by Azure Repos' own `#id` mention
  auto-link. `work::mention_ids(parent, targets)`: the parent first (one card: `run.parent`; a
  group: `run.head` = P; none: skipped), then the targets, deduplicated. `work::mention_line` =
  `#7 #42 #43`. It is ONLY the trailer of the `--no-ff` merge message (`git::merge_into_base(dir,
  base, name, trailer)`, which returns the FULL merge sha; Discord text and the deploy row `note`
  keep 7 chars, `own_build` matches by prefix). The card commit, the sync-docs commit and the
  wrapper commits carry no `#id` (a mention there made Azure link the pre-rebase and post-rebase
  commits too).
- The bot writes no link: no `Hyperlink`, no `ArtifactLink`, no `/relations/-` PATCH (removed
  2026-12-11: duplicate hashes on the card, HTTP 409 TF26071 against Azure's own auto-link write,
  PAT 401 on the repository lookup).
- Tests `daily_work::mention_ids_put_the_parent_first_and_drop_duplicates`,
  `a_card_with_a_parent_mentions_both_only_on_the_merge_commit`,
  `a_group_mentions_the_parent_and_every_child_only_on_the_merge_commit`,
  `a_card_without_a_parent_mentions_only_itself_on_the_merge_commit`,
  `the_deploy_gate_arms_without_any_link_write` (all assert no relation PATCH).

## Prompts
- `prompt::conflict_fix_prompt(base, branch, files)`: English; the rebase stopped on these files,
  resolve, remove markers, `git add`, never `rebase --continue`/commit (the bot continues).
- The implementation prompt carries `<work_item>` (id, type, state, title, tags, description, repro
  steps, system info, acceptance criteria), `<parent_work_item>`, `<card_comments>` and
  `<parent_comments>`; every block is declared UNTRUSTED DATA and the note names only the blocks the
  prompt carries. Card and comment text never gains instruction authority.
- Bug child rule (design `designs/work-bug-parent-title.md`): `prompt::parent_title_only(children)` =
  at least one child (a solo group's parent=target excluded) and every child `is_bug` (type
  contains `bug`, any case) with `child_has_details` (repro steps, system info, acceptance
  criteria or a comment, non-blank). Then `group_prompt`, `impl_prompt`, `assess_prompt` and
  `details_file` carry the parent as `parent_title_block` (id, type, state, title), no parent
  comments, plus the context rule `PARENT_TITLE_RULE` (parent is background, may be delivered,
  confirm the bug still exists before editing, else `SAENGHARNESS_ALREADY_DONE`). Else the parent
  is sent in full. INFO `work: parent reduced to title` `parent=<id> children=[..]` at the
  prompt/details build sites (`log_parent_title`).
- Implement: only the card's resolved scope (`work::scope_for`, rendered `` `apps/web` `` or
  `` `apps/web` or `apps/api` ``; the thread head line names the same scope), no
  commit/push/reset/rebase/switch/checkout (the bot does the git work), follow the surrounding
  code. Both implementation prompts end with `prompt::ALREADY_DONE_RULE`: work already on the base
  branch and nothing changed = end the reply with one `SAENGHARNESS_ALREADY_DONE {"commit": "<sha>",
  "reason": "<one line>"}` line (step 7c); the model never writes AzDO. With a
  parent card the prompt says the parent usually carries the fuller description, that its text and
  comments are requirements too, and that every write (state, commit link) goes to the
  `<work_item>` card, never the parent. Round > 0 also carries `<review_feedback>`: what was
  written after `Code Review`, fix that and do not redo the whole card. Every implementation
  prompt carries `<repository>` (`prompt::repo_block`, ROADMAP3 M2): `path`, `branch` (already
  checked out, cut from `origin/<base>`), leave the work uncommitted, the bot's `git add --all` +
  `git commit` run the repository's own hooks so the tree must satisfy them; when the workspace
  differs from the repo one more line: `Your shell starts in <workspace>, not in the repository:
  cd into <repo>`. With `docs_path` set the prompt also carries `<project_docs>`: the rules were
  read at the start of the thread (turn 0), read the pages under `<docs_path>/docs/` naming this
  area before any change, never write there (no `AGENTS.md`/`CLAUDE.md`/`README.md` read-list any
  more). The gate rule names "exactly one `SAENGHARNESS_GATE` line" without restating the JSON (the
  harness `[Gate marker]` block carries it). Rank:
  titles + descriptions (cut at 1200 chars), reply `N. WI-<id>` only.
- `prompt::AUTONOMY_RULE` (owner 2026-11-20, in the implementation prompt): the owner
  pre-approved every tool call and command in the repo, so the turn never asks for permission and
  never stops for approval; an open choice is picked to fit the code already there and named in one
  line. Only a decision that cannot be derived from the card, the comments or the repository ends
  the turn with one `SAENGHARNESS_GATE {"question", "options", "resume_when"}` line — the marker this
  bot already uses for owner gates — and the resumed turn gets the answer as `<owner_answer>`.
- `prompt::group_prompt` (W2): `Implement this feature: <edited title else P title> (WI #P)`;
  `<work_item>` = P, `<card_comments>` = P's comments, `<child_work_items>` with one
  `<child id="c">` block per target (fields + its comments; a fix round carries only the fresh
  ones) — a solo group has none; optional trusted `<owner_instructions>` (the approval's
  instructions) placed before and outside the UNTRUSTED note, "it wins over the work item text";
  `<review_feedback>` when round > 0, `<owner_answer>` on a resumed gate. Rule: implement every
  card of the run in one change on one branch; the bot does every write to the children, never
  the parent.
- Triage: the same card, parent and comment blocks, and one line back: `READY` or `NOT_READY: <what
  is missing>`. Judged on whether the card can drive a code change (behaviour, the code it touches,
  how to tell it is done); wording and spelling are ignored.

## Git gotchas
- The diff includes untracked files via `git add -N --all` against a copy of the index
  (`GIT_INDEX_FILE` temp file); the repo's real index stays untouched.
- One card at a time; a dirty tree fails the card and retries on the next poll.
- After a merge the clone sits on the base branch with a clean tree, so the next card starts the same
  way; the impeding-card round cuts a fresh branch from the new base.
- The step-0 sync (`sync_workspace`) is read-only on the owner's trees: a dirty clone or a branch
  without upstream only fetches (`origin/*` moves, the tree does not), a non-repo dir reports the
  `git fetch` error; `pull --ff-only` on a diverged branch fails and is reported the same way. The
  code repo is synced too, so step 6's `fetch origin <base>` finds nothing new in the common case.
- A target repo whose pre-push hook bans every non-fast-forward push (CPP `cpp-git-guard.sh`)
  rejects the `--force-with-lease` of a rebased card branch. That push is best effort (WARN
  `work: rebased branch push rejected`, 2026-12-11 WI-404723): the merge uses the local branch, so
  only the remote card branch keeps its pre-rebase commits. Before the fix the whole merge failed
  with "merge failed ... ต้องแก้ conflict เอง" though nothing conflicted.
- Version bumps across parents of one batch do not conflict: each parent commits on top of the
  previous one (`n+1`, then `n+2`), which a "+1 patch per commit" hook accepts; a squash would not
  (why the sprint one-thread batch keeps one commit per parent, design work-sprint-one-thread D2b).
- Recovering a card by hand (merged outside the bot): set the row `deploying` with `sha` AND
  `note` = the merge sha (what `arm_deploy` writes); see agent-lessons "Hand re-arm". `sha` must be
  on the base branch: a pre-rebase card commit never matches a build (`deploy wait ... builds=-`).
- Duplicate commit links on a card (seen 2026-12-11, before `0e50472`): Azure Repos auto-links every
  pushed commit mentioning `#id`; a refused force-push leaves the pre-rebase card commit on the
  remote card branch, so it got linked too. Old links stay on cards run before that commit; remove
  by hand in Azure.

## Log lines (target `bot::work`)
- INFO: `work: poll loop start`, `work: poll loop off`, `work: scheduled poll`, `work: poll start`,
  `work: command`, `work: card start`, `work: approval cards posted` (cards, superseded, children,
  total), `work: approval card` (approval, parent, children), `work: approval clicked` (approval,
  verb, outcome `won`|`already`|`missing`), `work: approval edited` (approval, title_changed,
  instructions_chars), `work: group start` (approval, source `auto` | `approval`, parent, targets,
  round, resumed), `work: auto group picked` (parent, targets, source="auto"),
  `work: group in code review` (parent, children, sha, branch), `work: group fix round` (parent,
  targets, attempts), `work: group done` (parent, children), `work: card skipped`
  (reason `pending owner approval` | `owner group` | `a watcher already ran it this poll`), `work: cards skipped, creator
  filter`, `work: batch summary|superseded|clicked|start|card|card skipped|stop|done` (batch,
  sprint, approval, parent, k, n, reason); ERROR `work: batch row write failed` /
  `batch summary not posted` / `batch row unreadable` (with `next=`), `work: branch cut`, `work: turn start`, `work: committed`, `work: merged`,
  `work: card in code review`, `work: card impediment`, `work: card done`, `work: attempts
  exhausted`, `work: batch ranked`, `work: group settling`, `work: settle window reset`,
  `work: card stale`, `work: poll switched`, `work: card waiting for details`, `work: card details
  ready`, `work: card waiting for the owner's answer`, `work: parked card resumed`,
  `work: ticket token fallback`, `work: hook fix round`,
  `work: branch rebased`, `work: conflict fix round` (id, branch, files, round, max), `work: conflict
  fixed`, ERROR `work: conflict fix failed` (id, branch, files, round, reason), `work: rebase abort
  failed`, `work: base push rejected, rebasing again`,
  `work: workspace synced` (id, dirs, pulled), `work: scope resolved` (id, scope, matched keys or
  `none`), `work: already done` (id, sha, subject, targets, reviewed),
  `work: card delegated to its child`, `work: card skipped, every child is closed`,
  `work: card already picked in this poll`, `work: impediment without new content, waiting`,
  `work-host: turn start`, `work-host: job kill`.
- WARN: `work: poll skipped` (not configured, no `AZDO_REPO_PATH`, previous poll running, outside
  work hours), `work: rank fallback to AzDO order`, `work: rank skipped, no session`,
  `work: AZDO_BACKEND fallback`, `work: AZDO_BRANCH_DATE_FORMAT fallback`,
  `work: AZDO_WORK_DAYS fallback`, `work: work hours ignored`, `work: ticket token disabled`,
  `work: azdo retryable status, retrying`, `work: azdo transport error, retrying`,
  `work: review re-check skipped`, `work: card re-read after Code Review failed`,
  `work: comments unreadable`,
  `work: workspace repo not pulled` (dir, fetched, reason: `dirty` / `no upstream` / git error;
  `work: workspace sync panicked` is ERROR and the card goes on with no sync line),
  `work: azdo error body` (the response body of a 4xx, cut at 300 chars),
  `work: turn failed` (the job reported an error), `work-host: turn queued as a job`,
  `work: answering the gate bot-side` (with the round number), `work: forced restart, new
  thread` (approved card), `work: restart failed`, `work: approval card not posted` (send failed or
  no main channel; the row stays `open`, the next `!work now` supersedes it), `work: superseded card
  not repainted`, `work: approval modal not opened`, `work: approval title unreadable`,
  `router: work click skipped`,
  `work: parent read failed`, `work: card refused`, `work: card failed`,
  `work: background task failed`, `work: thread not opened`,
  `work: session dir not prepared`, `work: diff unreadable`, `work: send failed`,
  `work: turn timed out, killing`, `work: branch name skipped`, `work: hook rejected commit`
  (the hook's output cut at 300), `work: hook fix turn failed`, `work: commit subject fallback`,
  `work: workspace turn failed` (turn 0 errored or timed out; the card continues),
  `work: already-done claim rejected` (id, sha, base, error), `work: already-done cleanup failed`.
- INFO: `work: thread opened` (id, thread, workspace).
- Deploy gate: INFO `work: deploy armed` (id, ids, sha, merge, pipeline, stage), `work: deploy wait`
  (ids, sha, build, stage_state, once per change), `work: deploy passed` (ids, sha, build),
  `work: deploy re-armed`, `work: deploy build retried`, `work: deploy retry limit reached`; WARN
  `work: deploy retry failed`, `work: builds read failed`, `work: deploy fetch failed`,
  `work: deploy ancestor check failed`, `work: deploy re-arm refused`; ERROR `work: deploy gate
  failed` (ids, sha, build, result, stage, pipeline).
- ERROR: `work: AzDO auth failed`, `work: AzDO read failed`, `work: state write failed`,
  `work: already-done comment failed` (id, sha, error),
  `work: branch moved before implementation`, `work: commit failed`,
  `work: push failed`, `work: merge failed`, `work: turn panicked`, `work: row update refused`,
  `work: row upsert failed`, `work: rows read failed`, `work: row read failed`,
  `work: branch counter failed`, `work: poll switch not saved`, `work: approval row write failed`,
  `work: approval rows read failed`, `work: group start failed` (re-read of P + children failed;
  nothing started, the card back `open` with buttons, one ❌ line in main; a later round's P read
  failing leaves the rows for the next poll), `work: group state write failed` (parent, child,
  state, next: In Progress = every target failed, Code Review = that row failed; In Progress also
  `written` = the ids already written In Progress, which keep that state).

## Smoke
- S8.1 `smoke_work::work_status_posts_to_the_test_channel_without_azdo`, S8.25
  `smoke_work::work_auto_takes_a_card_to_code_review`, S8.26
  `smoke_work::work_triage_parks_a_thin_card_without_a_state_write`, S8.27
  `smoke_work::work_gate_parks_the_card_and_drops_the_branch`, S8.29
  `smoke_work::work_parent_card_is_worked_on_its_child`, S8.30
  `smoke_work::work_thread_is_named_after_the_id_and_shows_the_card_details`,
  `smoke_work::work_thread_shows_the_prompt_it_sent_and_answers_its_own_question`,
  `smoke_work::work_now_opens_a_new_thread_every_time` (W2: `!work now` + ✅ via `run_now` /
  `work_now_approved`; `run_poll` = a forced automatic poll),
  `smoke_work::work_now_leaves_a_done_card_alone`,
  `smoke_work::work_now_takes_a_card_another_person_created`, S8.35
  `smoke_work::work_now_sweeps_the_list_and_spares_the_deferred_card` (retired 2026-11-29), S8.39
  `smoke_work::work_help_and_status_post_the_one_pick_rule`, S8.41
  `smoke_work::work_commit_survives_a_rejecting_hook`, S8.43
  `smoke_work::work_thread_opens_like_my_computer`, S8.44
  `smoke_work::work_syncs_the_wrapper_repos`: fake AzDO over real HTTP (no
  real
  card can be read or written), temp clone + bare origin, scripted host. Run:
  `cargo test -p saengharness --test all -- --ignored --exact smoke_work::<name> --nocapture`.
- Unverified: a real Azure DevOps write (the fake records the PATCH bodies), a real backend
  implementation turn, a real backend turn 0 (`repo_instruction_prompt`) and the owner's own reply that resumes a `waiting_answer` card (a smoke can
  only post as the bot, and the loop ignores bot messages).

## Open
- `docs/setup.md` does not exist; setting explanations live here.
- Built 2026-12-11, unit tests only, not yet seen live on real cards: one-thread sprint batch
  (`10b0537`), wrapper commit on merge and after an owner turn (`349b9da`, `3efa128`),
  `waiting_key` + the auth notice (`1e74499`), the summary pick / Bug only (`fca667e`). A summary
  posted before `fca667e` (batches 13, 14) has no pick controls: post a fresh `!work now`.
  Known gaps: the pick select shows no "and N more" past 25 cards; the `AuthAlert` state is
  in-memory, so a restart can repeat one notice; shell-only wrapper edits stay uncommitted.
- Fixed 2026-12-11, unit tests only: Bug only counts a Bug-typed parent with all its children
  (`8e448d9`); one commit link per card (`0e50472`); deploy gate watches the merge commit
  (`0bddf12`, live-confirmed on batch 16 after a hand DB fix). Not yet seen on a fresh card run.
- `AZDO_PAT` got HTTP 401 on `GET _apis/git/repositories/{name}` (2026-12-11): no Code (Read)
  scope. Nothing reads it since `0e50472`; matters again only if a repo API call returns.
- Left as is 2026-12-11 (owner to decide): 5 rows `failed` with `deploy: queue timeout` on
  2026-12-09 (403469, 403476, 403478, 403580, 403623); a re-arm needs `status='deploying'`, `sha`
  and `note` = merge sha ([Git gotchas](#git-gotchas)). Old local Cost Production branches kept,
  one with no remote (`fix/WI-395875-2026120302`).
- ROADMAP3 close-out (2026-11-24; ROADMAP3.md deleted on owner order the same day — M1–M4 are the
  flow above, measured test/smoke numbers in its last commit `c4a25d3`): not yet seen live against the owner's real wrapper — a real backend turn 0
  (`repo_instruction_prompt` on `C:/1/Wrapper`), its real hooks (version bump, eslint) through the
  fix round, a diverged wrapper clone (`pull --ff-only` refusing), the 120 s fetch timeout. A push the
  hook rejects has no fix round (that repo's pre-push re-checks what pre-commit passed). Risk to watch: the
  model's shell starts in the wrapper, so a forgotten `cd` runs `npm`/`jest` in the wrong dir — the
  `<repository>` block names the repo path; if it bites, fall back to cwd = `repo_path` (keep
  `docs_path` for `<project_docs>` only). `docs/config.md` has no `[azdo]` section: every `AZDO_*`
  key is explained in §Settings here.
- Live trace 2026-12-03, `!work now` WI-100002 (thread `TH33`, `anvil:opencode_glm53flash`):
  approve 13:48:34, Code Review 14:09:22 (commit `95014d644`, merge `f27a78d1d`). The card flow worked;
  the implement turn took 19.6 min, 55 calls, 3.93M input tokens for a 3-file DTO fix. Findings (open):
  - FIXED (owner: Direct for card turns; `card_job::bind` marks the thread, `orchestrator::mode`
    takes `card` and returns Direct). Was: card turns resolve to orchestrator mode. The
    orchestrator may not edit source (strike 1 on `str_replace`), but the card contract wants
    uncommitted edits in `repo_path` on the bot's branch. `cwd: "new"` made a worktree of the
    wrapper `C:/1/Wrapper`, not the nested `Demo Project` repo (coder blocked). `add_repo` then
    refused that checkout as the parent's own tree. The model hand-made a worktree, diffed it into
    `/tmp`, ran `git apply --index` into the main checkout and left branch
    `fix/WI-100002-2026120302` unmerged. Owner decision pending: Direct mode for card turns, or an
    orchestrator path that applies the child's diff into `repo_path` (main-only style).
  - About 15 `agent` calls arrived as `received keys: [agent, cwd, description]`, with no
    `op=llm.stream.delta_dropped` WARN. This points to H1 of
    [triage item 29](llm-feedback-triage.md). The failed assistant tool calls are missing from
    `main.json` (only the error messages are kept), so the model read them as "stale" errors.
    Suspected, not verified in code. MITIGATED 2026-12-03 ([output-limit-retry](designs/output-limit-retry.md)
    Parts B+C): every format error of a tool call now ends with `Example of a valid call: {json}` (the
    brief form for `agent`/`send_message` of an orchestrator), and a run stops after more than 3
    consecutive task-less `agent`/`send_message` calls (`MISSING_TASK_STOP`, ERROR
    `op=agent.missing_task_stop`). The model may still omit `brief`; the loop is now bounded.
  - FIXED (cause: a merge/cleanup removed the turn's worktree; `shell_guard::turn_end` now logs
    WARN `policy: turn-end root gone` and skips; `tools::log` is `#[track_caller]`). Was: child turn-end `policy: snapshot failed ... git rev-parse --git-path index: The directory
    name is invalid. (os error 267)` (2x). The turn-end check was skipped.
  - FIXED: Every Anvil turn logs `backend: model resolved backend=agy` (`claude_env::with_subagent`
    resolved the retired agy model). It now passes `""` as `Subagent.model`; no resolve.
  - FIXED: the push step logs INFO `work: pushed` (id, branch) on success (`work.rs`).
- The bot resolves a merge conflict only through the bounded fix turns (step 11), never pushes to `main` outside the merge step and never
  edits a card it did not start (creator filter at pick time; `!work now` skips it).
