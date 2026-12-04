# Work board (`!work sync`, `/work` Taskboard mirror)

Read-only mirror of Azure Boards Sprint Taskboards into `bot.db`. Design (owner approved
2026-11-28): [designs/work-sync-taskboard.md](designs/work-sync-taskboard.md). W1 (sync + store) and
W2 (HTTP routes + `/work` page) are shipped. The auto loop ([daily-work](daily-work.md))
is untouched: separate tables, no agent job ever starts from a synced card.

## Where
- `crates/bot/src/work/board.rs`: `SCHEMA` (tables `azdo_board_scopes`, `_sprints`, `_items`,
  `_members`, `_comments`, `_types`, `_runs`; last step of `bot::MIGRATIONS`), `SPRINT_RE` +
  `sprint_number`, row builders `ItemRow::from_raw` / `CommentRow::from_raw`, `BoardStore`
  (writes + the read-time board model).
- `crates/bot/src/work/board_sync.rs`: `BoardSync` (`run`, `busy`, `missing`), `parse_scopes`,
  `SyncReport`.
- `crates/bot/src/work/azdo.rs`: read calls added for the sync (`api_url_in` = explicit
  project/team): `team_iterations`, `taskboard_columns`, `team_settings`, `iteration_item_ids`,
  `fetch_raw` (`$expand=all`, batches of 200, `errorPolicy=omit`), `work_item_types`,
  `process_id`, `type_layout`, `comments_raw` (follows `continuationToken`), `get_bytes` (icon
  SVG; refuses any URL outside `org_url`, one attempt). `FIELDS`, `WorkItem`, `fetch_work_plan`
  and the writes are unchanged.
- `crates/bot/src/work.rs`: `Config::{sync_scopes, sync_assignee, sync_sum_field}`,
  `Work::attach_board(sync, port)`, `!work sync` arm, help line, status card `🗂️ Taskboard` line.
- `crates/bot/src/work_board_api.rs`: `routes`, `WorkBoardApi {port, secret, data_dir, board}`,
  `sanitize_html`, `item_json`, `taskboard_url`, `valid_guid`, `PAGE`/`SCRIPT`/`CSP`; page
  `assets/web/work.html` + `assets/web/work.js` (`include_str!`).
- Wiring: `lifecycle/wiring.rs` opens a separate `bot.db` connection (`board_db`), builds
  `BoardStore` + `BoardSync` and attaches them to `Work` in the commands closure; port =
  `kanban_port` (the memory-API web port, 8766; 0 when it did not bind). The `/work` routes are
  merged in `memory_api::start_with` before that closure runs, so they hold the slot
  `work_board: Arc<OnceLock<Arc<BoardSync>>>` the closure fills; empty slot = 503
  `{"error":"work board not ready"}` on every `/api/work/*` route (`/work`, `/work.js` still 200).

## Commands
- `!work sync`: not configured (first empty of `AZDO_ORG_URL`, `AZDO_PAT`, `AZDO_SYNC_ASSIGNEE`,
  `AZDO_PROJECT`, `AZDO_TEAM`) = one line naming the key, no HTTP call. `AZDO_PROJECT` is
  required even when `sync_scopes` names every project: `Azdo::require` rejects every call
  without it (`BoardSync::missing`). Running = `⏳ sync กำลังทำอยู่`.
  Else replies `🔄 sync Azure Boards...`, runs `BoardSync::run` via `Work::spawn`, then posts
  `✅ sync เสร็จ — N team · N sprint · N การ์ด (แม่ N) · N คอมเมนต์ · X.X s · http://127.0.0.1:<port>/work`
  (+ one `⚠️ <scope> ไม่สำเร็จ: ...` line per failed scope), `🔑 Azure DevOps: ...` on
  `AzdoError::Auth`, or `❌ sync ไม่สำเร็จ: ...`. Texts are `t!(th:, en:)`.
- Progress card (`POST /api/work/sync` too): every `BoardSync::run` publishes `SyncProgress` on a
  `tokio::sync::watch` (`BoardSync::subscribe`; `begin`/`step` per flow step, `outcome` Ok /
  Partial / Failed + `SyncReport` at the end). `Work::attach_board` spawns `progress_card_driver`
  (own `tokio::spawn`, not `Work::spawn`: it waits for the next sync forever, so
  `join_background` must not await it; it ends when the `BoardSync` drops). Per new run it posts
  ONE embed in the Work main channel (none + WARN when `main` is unset), repaints through
  `EditQueue::queue_edit` on each step and every 5 s (`SYNC_CARD_TICK`, constant, not
  `LIVE_CLI_PROGRESS_INTERVAL_S`), then `flush_edit` + `close`. Render = pure
  `board_sync::progress_embed(&SyncProgress, now, url)`: author `🔄 sync Azure Boards…` /
  `✅ sync เสร็จ` / `⚠️ sync บางส่วนไม่สำเร็จ` / `❌ sync ไม่สำเร็จ`, numbered `✅`/`❌` finished
  steps then `⏳ <current>`, field `⏱️ <elapsed>` (frozen at the end), final `Summary` field with
  counts, failed scopes and the `/work` url. The text replies above are unchanged.
- `!work` status card: `🗂️ Taskboard: http://127.0.0.1:<port>/work · synced <N>m ago` (from
  `BoardStore::last_synced`, the newest `azdo_board_scopes.synced_at`); `never synced` before the
  first run. Store read only, no AzDO call.

## Sync flow (`BoardSync::run`)
One run at a time (`tokio::sync::Mutex::try_lock`; `busy()` = locked). A run holds
`common::busy::hold("work-sync")` until it returns, so the idle self-restart
([idle-restart](idle-restart.md)) cannot kill it (bug 2026-11-30: restart 10 s into a sync, no
`sync done`, `/work` polled to its deadline). Per scope `(project, team)`:
1. `GET {org}/{project}/{team}/_apis/work/teamsettings/iterations` -> keep `name` matching
   `^Sp ([0-9]+)$` with N >= 1 (`Sp1`, `SP 1`, `Sprint 1`, `Sp 1a`, `Sp 0`, `Sp 1 ` skipped).
2. `work/taskboardcolumns` (`columns`) and `work/teamsettings` (`workingDays`).
3. Per sprint `work/teamsettings/iterations/{id}/workitems` -> every `source.id` / `target.id`.
4. All ids once, `fetch_raw`; `System.AssignedTo.uniqueName` == assignee (ASCII case-insensitive)
   -> member role `mine` on that sprint.
5. `System.Parent` of each `mine` item not itself `mine` on that sprint -> `fetch_raw` for the ids
   not read yet -> role `parent` on that sprint (even when assigned to someone else / in another
   sprint / in no sprint). Unreadable parent = WARN, card kept without it. Siblings and
   grandparents are never fetched.
6. `wit/workitemtypes` once per project per run (colour, `referenceName`, states with category;
   cached in `ProjectTypes` with the process id and each seen type's icon + layout, so a second
   scope of the project re-reads none of them); for types seen: icon SVG (`get_bytes`) and layout (`_apis/projects/{p}/properties?keys=System.ProcessTemplateType`
   at `<api_version>-preview.1` -> `_apis/work/processes/{id}/workItemTypes/{ref}/layout`). A
   layout/properties failure (401/403/404, any error) = WARN, `layout_json = ''` (generic layout).
7. Comments (`comments_raw`, `$top=200`, `order=asc`, `comments_version()` api version) only
   for items whose `rev` differs from the stored one or that are new. The in-memory revs are
   updated after each scope commits, so an item on two scopes is read once per run.
8. `BoardStore::write_scope` = one transaction: upsert scope (clears `last_error`), replace the
   scope's sprints, upsert items and types, replace the comments of re-read items, replace the
   scope's members. Types upsert on `(project, name)`: colour, ref_name, states always updated;
   an empty `icon_svg` / `layout_json` (type not seen on this scope) keeps the stored value.
   Any AzDO error in 1-7 or a failed `write_scope` = scope failed: `record_error` sets
   `last_error` (`store: <error>` for a write failure), the scope's previous rows stay. After every scope succeeded: `prune` deletes items no member row
   holds and their comments (a failed scope blocks pruning for the run).
9. `azdo_board_runs` row (`start_run` / `finish_run`: ok, counts, error). `run` returns `Err`
   only when not configured, busy, or every scope failed; a partial run is `Ok` with
   `SyncReport::failed`.

## Store API (for W2)
All structs are `serde::Serialize`. HTML (fields, comments) is stored and returned raw; W2
sanitizes.
- `BoardStore::new(conn, sum_field, assignee)`; `conn` carries `bot::MIGRATIONS`.
- `tree() -> Vec<ScopeNode>` (`tree_at(today)` for tests): `{team, project, scope, synced_at,
  last_error, default_sprint, sprints: [SprintNode]}`; scopes by team, project. `SprintNode`:
  `iteration_id, label, name, number, path, start_date, finish_date, time_frame, work_days,
  work_days_left`. Sprints by `start_date` (nulls last), then `number`. `label` = name, or
  `Sp 1 · Phase 2` (parent path segment) when two sprints of one scope share the name.
  `work_days` = team `workingDays` between start and finish (both counted; bad/empty list =
  Mon..Fri); `work_days_left` = from today (counted) to finish, 0 after finish.
  `default_sprint` = `time_frame == "current"`, else the latest started, else the last.
- `sprint_board(scope, iteration_id) -> Option<SprintBoard>`: `{scope, sprint, columns: [{name,
  total}], rows: [{item, total, cells: [[Card] per column]}], types: {name: {ref_name, color,
  icon_svg, states}}}`. Rows = every `parent` member + every `mine` member whose parent is not on
  the board (plus a `mine` card whose parent is itself only a card, so nothing hides); order
  `rank` asc (nulls last), then id. Cards = `mine` members under a row; column = the
  `(work_item_type, state)` mapping, else the first column whose mapped states share the state's
  category (`states_json`), else column 0 (one WARN `work-board: state not mapped` per
  (type, state) until the next `write_scope`); cell order rank, then id. `Card.sum` = `sum_field`
  read from `fields_json`; column/row totals sum it over cards (rows' own value not included).
  `Card.mine` = role `mine` or assigned to the sync assignee. JSON field `type` = work item type.
- `item(id) -> Option<ItemDetail>`: `{header: ItemHeader, fields (fields_json as JSON), relations:
  [{rel, name, id, url, title, state, type}] (title/state/type when the target is synced),
  comments (newest first by created_date, comment_id), layout (layout_json or ''), type_info}`.
- `members(scope, iteration_id)`, `last_synced()`, `revs()` also public.
- `BoardSync::run().await -> Result<SyncReport, AzdoError>`, `BoardSync::busy()` (W2's POST
  returns 409 on it), `BoardSync::store()`.

## Config (`[azdo]`, env-style `AZDO_*`)
- `sync_scopes = []` (`AZDO_SYNC_SCOPES`, `"<Project>/<Team>"` comma list): empty = `project` +
  `team`; an entry without `/` is skipped with WARN `work-board: scope skipped`.
- `sync_assignee = ""`: empty = `assignee`; both empty =
  refuse.
- `sync_sum_field = "Microsoft.VSTS.Scheduling.RemainingWork"`: any reference name in
  `fields_json` (e.g. `Custom.EstimatedEffort`), no migration needed.
- PAT scopes: `Work Items (Read)`; layout also `Process (Read)`, else generic layout.

## Logs (target `bot::work`, grep `work-board:`)
- INFO `sync start` (run_id, scopes, assignee), `scope synced` (scope, sprints, items, parents,
  comments_read, ms), `sprint skipped` (scope, name, reason), `pruned` (removed), `sync done`
  (run_id, ok, scopes, failed, totals, ms), `sync busy`, `progress card posted` (run_id, channel,
  message), `progress card final` (run_id, outcome, ms).
- WARN `no main channel, progress card skipped` (run_id), `progress card post failed` (run_id,
  channel, error; `next = sync continues without the card`); edit failures log in `edit-queue:`.
- WARN `state not mapped` (work_item_type, state, column), `layout unavailable` (scope,
  work_item_type or project, status), `icon unavailable`, `parent unreadable` (child, parent),
  `scope skipped`, `sync not configured` (key), `store read failed` (op, error).
- ERROR `scope failed` (scope, error; previous rows kept), `store write failed` (op, scope or
  run_id, error). The PAT is never logged.

## HTTP
`work_board_api::routes`, same socket as Kanban. Guard = `kanban_api::local_check(&req, port,
secret)` (Host/Origin loopback, or a LAN peer's IP literal; DNS name 403). `secret` =
`SAENGHARNESS_API_SECRET`: `X-Api-Secret` / `Authorization: Bearer` on every `/api/work/*` (401
`{"error":"unauthorized"}`); `/work` and `/work.js` are exempt (the guard passes an empty secret
for them). POST needs `Content-Type: application/json` (415). WARN `work-board-api: rejected`
(path, reason).
- `GET /work`: page, header `Content-Security-Policy: default-src 'self'; script-src 'self';
  style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self';
  frame-ancestors 'none'` + `X-Content-Type-Options: nosniff`. `GET /work.js`: `application/javascript`.
- `GET /api/work/tree`: `BoardStore::tree()` as is.
- `GET /api/work/board?scope=<project/team>&sprint=<iteration id>`: `sprint_board` plus `team`,
  `project`, `taskboard_url` (`{org}/{project}/_sprints/taskboard/{team}/{iteration path, `\` ->
  `/`}`, segments percent-encoded). No `sprint` = the scope's `default_sprint`. `scope` missing
  400; unknown scope/sprint 404. `types[name] = {ref_name, color, icon, states}`: `icon` =
  `data:image/svg+xml;base64,<stored svg>` or null; the raw `icon_svg` is never sent. Cards carry
  `area_path` (Area filter).
- `GET /api/work/items/{id}`: `{header, fields, html_fields, relations, comments, layout,
  type_info}`. `html_fields` = `System.Description`, `Microsoft.VSTS.TCM.ReproSteps`,
  `Microsoft.VSTS.TCM.SystemInfo`, `Microsoft.VSTS.Common.AcceptanceCriteria`, `System.History`
  + every `HtmlFieldControl` id in the layout; each of those string values and every comment
  `html` passes `sanitize_html`; other fields are returned as stored (the page shows them via
  `textContent`). `layout` = the stored process layout (parsed JSON with `pages`), else the generic
  one `{generic: true, pages: [{sections: [left HTML groups, Details, Related Work]}]}`: left =
  the four HTML fields the item has (Description alone when none); Details = Priority, Severity,
  Remaining Work, Effort, Tags + every non-`System.*`, non-HTML field with a value, label = last
  reference-name segment; right = one `LinksControl`. Unknown id 404.
- `POST /api/work/sync`: not configured (`BoardSync::missing`) 400 `not configured: <KEY> is
  empty`; `busy()` 409 `sync already running`; else `tokio::spawn(run())` and 202
  `{"status":"started"}`. INFO `work-board-api: page sync started|finished`, ERROR `page sync
  failed`. Known gap (ponytail): two POSTs in the same instant both pass `busy()`; the second
  `run` returns its own busy error.
- `GET /api/work/attachments/{guid}?name=<file>`: `guid` must be `8-4-4-4-12` hex (`valid_guid`)
  else 400 before any I/O. Cache `<data>/work_board/attachments/<guid lowercased>`; miss =
  `Azdo::get_bytes("{org_url}/_apis/wit/attachments/<guid>?api-version=..")` (PAT,
  refuses any URL outside `org_url`; org-level, no project segment, so an item of any
  `sync_scopes` project resolves, not only `AZDO_PROJECT`'s), written to the cache, INFO `work-board: attachment cached`
  (guid, bytes). Upstream failure 502, ERROR `work-board: attachment failed`. No URL parameter
  exists (`url=` is ignored): no SSRF. Response `Content-Type` = png/jpeg/gif/webp/bmp from
  `name`'s extension or the magic bytes, else `application/octet-stream` +
  `Content-Disposition: attachment` (never SVG/HTML); always `nosniff`, `Content-Security-Policy:
  default-src 'none'; sandbox`, `Cache-Control: private, max-age=86400`. ponytail: whole body in
  memory, no size cap.
- `sanitize_html(raw, org_url)` (ammonia 4): tags = text formatting (`b strong i em u s strike del
  ins sub sup small mark br p div span hr`), headings, lists (`ul ol li dl dt dd`), tables, `code
  pre blockquote img a`; `script style iframe object embed noscript template` dropped with their
  content; attributes `a[href title]`, `img[src alt width height]`, `td/th[colspan rowspan]`,
  `ol[start]`, `style` (properties `color`, `background-color`, `text-align`, `font-weight`
  only); schemes http/https/mailto; `a` gets `rel="noopener noreferrer" target="_blank"`.
  `img src` = `{org_url}[/<project>]/_apis/wit/attachments/<uuid>[?fileName=x]` (case-insensitive
  prefix) -> `/api/work/attachments/<uuid>[?name=x]`; any other source (foreign host, `data:`,
  bad uuid, raw relative path) loses `src`. A relative URL survives only as the proxy path.
- Icon choice: SVG is never inlined; `<img src="data:image/svg+xml;base64,..">` runs no script
  (SVG as an image is inert), and CSP `img-src 'self' data: blob:` allows it.

## Page
`assets/web/work.html` (markup + inline `<style>`, one `<script src="/work.js">`) +
`assets/web/work.js` (no build step, no inline script, no handler attributes). Static labels in
English; every untrusted string goes through `textContent`; `innerHTML` only on server-sanitized
HTML (lines marked `// sanitized server-side`).
- Sidebar 260px (200px below 900px): brand `Saengharness Work`, `#tree` Team > Project > sprint
  label (`current` marker, active = accent left border), a scope's `last_error` in red, `Sync`
  button, `synced 3m ago` / `never synced`, all errors in `#syncError`; Theme and Secret buttons.
  Last picked scope/sprint in `localStorage` `saengharness_work_sprint`; else the first scope's
  `default_sprint`.
- Header: team name (20px semibold), tab `Taskboard`, `#sprintPick`, `#personPick` (`Person: All`
  + names on the board), `16 Nov - 27 Nov` (UTC dates), `N work days remaining` (current sprint,
  `work_days_left`) or `N work days`, `Open in Azure DevOps` = `taskboard_url`.
- Filter bar: keyword (id, title, tags; 150 ms debounce), multi-select dropdowns Types, Person,
  States, Tags (`;` split), Area, Parent Work Item (rows); picked values show as chips with `x`;
  the bar's `x` clears all. A row shows when its item or one of its cards matches; Parent filters
  rows.
- Grid: CSS grid `200px repeat(N, minmax(220px, 1fr))`, horizontal scroll, sticky header row =
  `Collapse all`/`Expand all` + `<column> <total>`. Expanded lane: `v` + parent card (+ row total)
  + one cell per column. Collapsed lane: one line `> <type icon> <id> <title> (<visible cards>)`.
  Collapsed ids per `<scope>|<sprint>` in `localStorage` `saengharness_work_collapsed`.
- Card: 4px left border in the type colour, type icon (`<img>` data URL; colour square when
  none), **id** + title (3 lines, `-webkit-line-clamp: 3`), state dot (state colour from
  `types[type].states`) + state, initials avatar (hsl hashed from the name) + name, `sum`
  right-aligned when non-null. Click = modal; ctrl/cmd-click or middle-click = AzDO URL.
- Modal (`#modal`, `#item-<id>` hash; `hashchange` opens/closes; Esc or backdrop click closes):
  4px top/left edge in the type colour, caps `<TYPE> <id>`, `<id> <title>` 20px, avatar +
  assignee, `N Comments` (scrolls to Discussion), tag pills, `Open in Azure DevOps`, expand and
  close icons; row 2 State (dot) / Reason, Area / Iteration, `Updated by <changed_by>: <date>`.
  Body = the layout's first custom page; sections as columns (`2fr 1fr 1fr`, fewer when fewer
  sections; 1 column below 900px); group = bold title + hairline; `HtmlFieldControl` = sanitized
  HTML in a scroll box (`max-height: 480px`); other controls = muted 12px label over the value
  (`–` when empty; identities by `displayName`; ISO dates localised); hidden controls,
  contributions and `WorkItemLogControl`/`AttachmentsControl`/`DeploymentsControl`/
  `DevelopmentControl`/`WorkItemClassificationControl` skipped; `LinksControl` or a group named
  `Related Work` = Parent / Child / Related lists (type icon, `#item-<id>` link, title, state; `(not
  synced)` when the target is not stored). Discussion at the bottom of the first column, newest
  first, avatar, name, relative date, sanitized HTML.
- Palette per design §4 (CSS vars, `[data-theme=dark]`), default from `prefers-color-scheme`,
  toggle stored in `localStorage` `saengharness_work_theme`. Font `"Segoe UI", "Leelawadee UI",
  system-ui`, 14px.
- Secret: `localStorage` `saengharness_api_secret` (shared with `/kanban`), sent as `X-Api-Secret`
  (not `Authorization`: the LAN Basic login keeps it); a 401 shows the Secret button.
- Attachment images (secret set): an `<img>` cannot send `X-Api-Secret`, and the attachment
  route keeps the secret rule. `sanitizedHtml` parses the sanitized HTML in an inert
  `<template>`, strips `src` from each `img` under `/api/work/attachments/`, fetches it with
  `apiBlob` (`authHeaders`) and sets a `URL.createObjectURL` blob URL (CSP `img-src blob:`);
  `revokeBlobs` revokes them on modal close/reopen (a late fetch of a closed modal is revoked at
  once). Failure = `alt` `attachment unavailable: <error>`. No secret set: plain `src`. The
  secret never goes in a URL.
- Sync: `POST /api/work/sync`, then `GET /api/work/tree` every 2 s until any scope's
  `synced_at`/`last_error` changes (15 min cap), then reload tree + board. No other timer.
- Unverified: the look next to the AzDO taskboard in a real browser (owner step WS.3).

## Tests
- `crates/bot/tests/work_board.rs` (23 tests): `sync_holds_the_idle_busy_flag`,
  `progress_lists_each_step_and_the_outcome`, `progress_embed_shows_current_step_and_elapsed`,
  `work_sync_posts_a_progress_card_in_the_main_channel`, 
  `work_sync_without_a_main_channel_posts_no_card_and_still_summarises`, `sprint_filter_keeps_only_sp_n`,
  `sync_stores_only_the_sp_n_sprints_of_the_team`, `sync_keeps_assigned_items_and_their_parents`,
  `assignee_match_ignores_case`, `resync_drops_an_item_that_left_the_sprint`,
  `comments_reread_only_when_rev_changed`, `comments_follow_the_continuation_token`,
  `board_places_cards_by_column_mapping_and_falls_back_by_category`,
  `board_rows_are_parents_and_parentless_mine_in_rank_order`,
  `duplicate_sprint_names_get_the_phase_label`, `failed_scope_keeps_previous_rows`,
  `scopes_of_one_project_keep_each_others_type_icons_and_layouts`,
  `store_write_failure_records_last_error`, `missing_names_the_project_the_http_layer_requires`,
  `layout_403_falls_back_to_generic`, `work_sync_command_replies_and_posts_the_summary`,
  `work_sync_refuses_without_an_assignee`, `sync_assignee_falls_back_to_assignee`.
- Fake server: `azdo_fake::Taskboard` in `crates/bot/tests/azdo_fake/mod.rs` (iterations,
  taskboard workitems, columns, teamsettings, `$expand=all` items, types, properties, layout
  status, paged comments, `fail_teams` -> 404, `*.svg` icon).
- `crates/bot/tests/work_board_api.rs` (7 tests): `board_endpoint_groups_rows_and_columns`,
  `item_endpoint_sanitizes_html`, `sanitize_html_keeps_only_org_attachments`,
  `attachment_route_rejects_a_non_uuid_and_never_takes_a_url`,
  `sync_endpoint_needs_json_and_409s_when_busy`, `guard_matches_kanban`,
  `routes_answer_503_until_the_board_is_ready`. Store seeded with `BoardStore::write_scope`;
  attachment + sync against `azdo_fake`. The attachment test asserts the org-level upstream path
  `/_apis/wit/attachments/<guid>`; the sanitizer test covers `img src` with another project's
  segment and with none.
- `js_function` in `work_board_page.rs` normalises `\r\n` to `\n` first: a Windows checkout
  (`core.autocrlf`) embeds `assets/web/work.js` with CRLF, and the `\n}\n` function-end search
  panicked `function end` there.
- `crates/bot/tests/work_board_page.rs` (4 tests): `page_has_csp_and_no_inline_script`,
  `attachment_images_load_through_the_secret_fetch_as_blob_urls`,
  `page_calls_only_known_api_segments`, `page_has_sidebar_grid_modal_and_filters`.
- Run: `cargo test -p bot --test all -- work_board:: work_board_api:: work_board_page::`.
