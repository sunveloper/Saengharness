# `!work sync` and the `/work` Taskboard (Azure Boards mirror)

Status: built 2026-11-29 (owner approved 2026-11-28; drift review passed after fixes). As-built
reference: [work-board](../work-board.md); it records every deviation (see As built below). Request:
owner message 2026-11-28 (`message.md` plus 4 screenshots of `Demo Project Team` Sprint
Taskboards Sp 1 and Sp 6 and two work item forms).

## Decisions
- D1 (owner, 2026-11-28): the synced board is a **new page `/work`** with **its own tables**. The
  Kanban (`kanban.rs`, `kanban_runner.rs`, `/kanban`) is not touched, so a synced card never starts
  an agent job.
- D2 (default, revisable at the gate): **read-only mirror**, Azure DevOps -> bot only. The page edits
  nothing; each card and the modal carry `Open in Azure DevOps`. The auto loop (`!work now`, poll)
  keeps writing state and links exactly as today.
- D3 (default): hierarchy labels = Azure DevOps objects: **Team** = AzDO team (`Demo Project
  Team`), **Project** = AzDO project (`Demo Project`), **Sprint** = iteration node named `Sp N`.
  Shown in the owner's order Team -> Project -> Sprint.
- D4 (default): sync scope = config list `[azdo] sync_scopes = ["<Project>/<Team>", ...]`; empty
  list = the one pair already configured (`project` + `team`).
- D5: HTML fields (Description, Acceptance Criteria, Repro Steps, System Info, comments) are kept as
  HTML and sanitized server-side with the `ammonia` crate (**new dependency**, MIT/Apache-2.0). The
  page loads its script from `/work.js` under a CSP without `'unsafe-inline'` for scripts. Reason: a
  card's HTML is written by any org member; a script in it would run on 127.0.0.1:8766, next to the
  Kanban API that starts agent jobs with a shell.

## Goals
- G1 `!work sync` (and a `Sync` button on `/work`) pulls, for every scope: the team's sprints whose
  iteration node name matches `^Sp \d+$` with N >= 1; every work item on those sprints' taskboards
  assigned to `sync_assignee`; the direct **parent** of each such item even when the parent is not
  assigned to that person or sits in another sprint.
- G2 Store it in new SQLite tables (in `bot.db` through `bot::MIGRATIONS`) keyed so the board is
  rendered as Team -> Project -> Sprint -> parent rows -> child cards per taskboard column.
- G3 Keep every field AzDO returns (`fields_json`), plus extracted columns for State, Reason, Type,
  ID, Title, Tags, Priority, Severity, Assignee, Remaining Work, Effort / Story Points, Area,
  Iteration, Parent, backlog rank, changed date/by; the comment thread with author and dates; the
  work item type's colour, icon and state colours; the team's taskboard columns; the form layout.
- G4 `/work` mirrors the Azure Boards Sprint Taskboard (screenshots 01, 03) and the work item form
  (02, 04): parent swimlanes with child cards across the team's state columns, collapse/expand,
  filters, sprint header with dates and work days, and a read-only work item modal laid out from
  the AzDO form layout.
- G5 Incremental: comments are re-read only for items whose `rev` changed; an item that left every
  synced sprint (unassigned, moved, sprint renamed) is removed at the end of a successful sync.

## Non-Goals
- Writing to AzDO from the page (drag between columns, edit fields, add comment, Save and Close).
- Backlog / Capacity / Analytics / Drop Plan / Goal tabs, burndown chart, team days off, History tab
  (revisions), Deployment and Development panels (AzDO contributions), avatars from AzDO (initials
  only; `imageUrl` needs the PAT).
- Siblings: children of a parent that are not assigned to `sync_assignee` (the taskboard's
  `Person: All` view). Grandparents (only the direct parent is fetched).
- Automatic periodic sync (manual `!work sync` / button only; a `sync_seconds` key can come later).
- Any change to the auto loop (`Work::poll_at`, `run_card`, `WorkItem`, `azdo_work_items`).

## Impact on the current `!work`
- `work.rs` `Work::handle_command`: one new arm `sync`; `help()` gains the `!work sync` line; the
  status card gains one line `🗂️ Taskboard: <page url> · synced <relative time>` (store read only).
- `work/azdo.rs` `Azdo`: new read calls only (below); `FIELDS`, `WorkItem`, `fetch_work_plan` and
  every write call stay as they are, so `crates/bot/tests/daily_work.rs` is unaffected.
- New modules: `work/board.rs` (tables, store, board model), `work/board_sync.rs` (sync flow),
  `work_board_api.rs` (routes + sanitizer). New assets `assets/web/work.html`, `assets/web/work.js`.
- Wiring (`lifecycle/wiring.rs`): routes merged on the memory-API server next to `kanban_api`
  (same port 8766, same `kanban_api::local_check` guard); `BoardSync` handed to `Work`.

## Design

### 1. Data model (`work/board.rs`, `SCHEMA` appended to `bot::MIGRATIONS`)
All tables prefixed `azdo_board_`; the auto loop's `azdo_work_items` is untouched.

```sql
CREATE TABLE IF NOT EXISTS azdo_board_scopes (
  scope TEXT PRIMARY KEY,            -- "<project>/<team>"
  project TEXT NOT NULL, team TEXT NOT NULL,
  columns_json TEXT NOT NULL DEFAULT '[]',   -- taskboardcolumns: [{name, order, mappings:[{workItemType, state}]}]
  working_days TEXT NOT NULL DEFAULT '[]',   -- teamsettings workingDays
  synced_at INTEGER, last_error TEXT NOT NULL DEFAULT '');
CREATE TABLE IF NOT EXISTS azdo_board_sprints (
  scope TEXT NOT NULL, iteration_id TEXT NOT NULL,   -- iteration GUID
  name TEXT NOT NULL, number INTEGER NOT NULL,       -- "Sp 6", 6
  path TEXT NOT NULL,                                -- Demo Project\Development Team\Phase 2\Sp 6
  start_date TEXT, finish_date TEXT, time_frame TEXT NOT NULL DEFAULT '',  -- past|current|future
  PRIMARY KEY (scope, iteration_id));
CREATE TABLE IF NOT EXISTS azdo_board_items (
  id INTEGER PRIMARY KEY, rev INTEGER NOT NULL, project TEXT NOT NULL,
  work_item_type TEXT NOT NULL, title TEXT NOT NULL, state TEXT NOT NULL, reason TEXT NOT NULL DEFAULT '',
  assigned_name TEXT NOT NULL DEFAULT '', assigned_mail TEXT NOT NULL DEFAULT '',
  area_path TEXT NOT NULL DEFAULT '', iteration_path TEXT NOT NULL DEFAULT '',
  parent_id INTEGER, tags TEXT NOT NULL DEFAULT '', priority INTEGER, severity TEXT NOT NULL DEFAULT '',
  remaining_work REAL, effort REAL,                 -- Effort | StoryPoints | Size, first present
  rank REAL,                                        -- BacklogPriority | StackRank, first present
  comment_count INTEGER NOT NULL DEFAULT 0,
  changed_date TEXT NOT NULL DEFAULT '', changed_by TEXT NOT NULL DEFAULT '',
  web_url TEXT NOT NULL,
  fields_json TEXT NOT NULL,                        -- every field as AzDO returned it (HTML raw)
  relations_json TEXT NOT NULL DEFAULT '[]',        -- rel, target id, attributes.name
  synced_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS azdo_board_members (     -- which item shows on which sprint board
  scope TEXT NOT NULL, iteration_id TEXT NOT NULL, item_id INTEGER NOT NULL,
  role TEXT NOT NULL,                               -- 'mine' | 'parent'
  PRIMARY KEY (scope, iteration_id, item_id));
CREATE TABLE IF NOT EXISTS azdo_board_comments (
  item_id INTEGER NOT NULL, comment_id INTEGER NOT NULL,
  author_name TEXT NOT NULL, author_mail TEXT NOT NULL DEFAULT '',
  created_date TEXT NOT NULL, modified_date TEXT NOT NULL DEFAULT '', html TEXT NOT NULL,
  PRIMARY KEY (item_id, comment_id));
CREATE TABLE IF NOT EXISTS azdo_board_types (       -- per project + work item type
  project TEXT NOT NULL, name TEXT NOT NULL, ref_name TEXT NOT NULL DEFAULT '',
  color TEXT NOT NULL DEFAULT '', icon_svg TEXT NOT NULL DEFAULT '',
  states_json TEXT NOT NULL DEFAULT '[]',           -- [{name, color, category}]
  layout_json TEXT NOT NULL DEFAULT '',             -- process form layout; '' = generic layout
  PRIMARY KEY (project, name));
CREATE TABLE IF NOT EXISTS azdo_board_runs (
  id INTEGER PRIMARY KEY AUTOINCREMENT, started_at INTEGER NOT NULL, finished_at INTEGER,
  ok INTEGER NOT NULL DEFAULT 0, scopes INTEGER NOT NULL DEFAULT 0, sprints INTEGER NOT NULL DEFAULT 0,
  items INTEGER NOT NULL DEFAULT 0, comments INTEGER NOT NULL DEFAULT 0, error TEXT NOT NULL DEFAULT '');
```

Board model built at read time (`Board::sprint(scope, iteration_id) -> SprintBoard`), never stored:
- Rows: every `parent` member, plus every `mine` member that has no synced parent. Row order = `rank`
  ascending (nulls last), then id.
- Cards: every `mine` member whose `parent_id` is a row on that board, placed in the column whose
  `mappings` hold (`work_item_type`, `state`). No mapping: the column whose mapped states share the
  state's category (`states_json`), else the first column; one WARN `work-board: state not mapped`
  per (type, state) per sync. Card order inside a cell = `rank`, then id.
- A row item assigned to the owner is also flagged `mine` (screenshot 01: PBI 347942 row).
- Column totals and the row figure = sum of `sum_field` over that column's / row's cards
  (`[azdo] sync_sum_field`, default `Microsoft.VSTS.Scheduling.RemainingWork`; read from
  `fields_json` so a custom field such as `Custom.EstimatedEffort` works without a migration).
- Sidebar tree: Team -> Project -> sprints ordered by `start_date`, then `number`. Two sprints of one
  scope with the same name (e.g. `Phase 1\Sp 1`, `Phase 2\Sp 1`) are labelled `Sp 1 · Phase 2`
  (the parent path segment). Default sprint = `time_frame = current`, else the latest started.

### 2. Sync workflow (`work/board_sync.rs`, `BoardSync::run() -> Result<SyncReport, AzdoError>`)
One sync at a time (`tokio::sync::Mutex::try_lock`; busy = `⏳ sync กำลังทำอยู่`). Per scope, in order:
1. `GET {org}/{project}/{team}/_apis/work/teamsettings/iterations?api-version=7.1` -> keep nodes whose
   `name` matches `SPRINT_RE = ^Sp \d+$` and whose number parses >= 1 (case-sensitive, one ASCII
   space: `Sp1`, `SP 1`, `Sprint 1`, `Sp 1a`, `Sp 0` are skipped; INFO `work-board: sprint skipped`
   with name and reason).
2. `GET .../work/taskboardcolumns?api-version=7.1` (columns + mappings) and
   `GET .../work/teamsettings?api-version=7.1` (`workingDays`). Failure of either = scope error.
3. Per sprint: `GET .../work/teamsettings/iterations/{id}/workitems?api-version=7.1` -> ids on that
   taskboard (this endpoint applies the team's area paths, unlike a bare WIQL on the iteration
   path) and the `Hierarchy-Forward` pairs.
4. All ids of all sprints, deduplicated: `GET {org}/{project}/_apis/wit/workitems?ids=..&$expand=all
   &errorPolicy=omit` in batches of 200 (new `Azdo::fetch_raw`; `$expand=all` cannot be combined
   with `fields`, so it returns every field plus relations). Keep items whose
   `System.AssignedTo.uniqueName` equals `sync_assignee` case-insensitively -> role `mine`.
5. Parents: `System.Parent` of every `mine` item that is not itself `mine` on that sprint ->
   `fetch_raw` for the ids not already read (they may live in another sprint or no sprint) ->
   member role `parent` on each sprint where one of its children is `mine`.
6. Types: `GET {org}/{project}/_apis/wit/workitemtypes?api-version=7.1` once per project -> colour,
   `referenceName`, `states` (name, color, category), icon url -> the icon SVG fetched once with the
   PAT and stored (not shipped in the repo). Form layout:
   `GET {org}/_apis/projects/{project}/properties?keys=System.ProcessTemplateType&api-version=7.1-preview.1`
   -> process id -> `GET {org}/_apis/work/processes/{processId}/workItemTypes/{refName}/layout?api-version=7.1`
   per type seen. 401/403/404 on the layout = WARN `work-board: layout unavailable` and `layout_json
   = ''` (generic layout, §3), never a sync failure.
7. Comments for every item whose `rev` differs from the stored one (or new):
   `GET .../wit/workItems/{id}/comments?api-version=7.1-preview.4&order=asc&$top=200`, following
   `continuationToken` until absent. Existing `comments_version()` picks the preview suffix.
8. Write in one transaction per scope: upsert scope, sprints (delete the scope's sprints not seen),
   items, types, comments of re-read items (delete + insert per item); replace that scope's members.
   After every scope succeeded: delete items with no member left and their comments. A failed
   scope keeps its previous rows and records `last_error`; other scopes still commit.
9. `azdo_board_runs` row with counts and duration; returns `SyncReport`.

HTTP: the existing `Azdo::call` (Basic `:<PAT>`, 3 attempts on transport errors and
429/500/502/503/504, `Retry-After`, 401/403 = `AzdoError::Auth`). `api_url` gains a variant taking
project/team explicitly (today it reads `cfg.project`/`cfg.team`). PAT scope needed: `Work Items
(Read)`; process layout also needs `Process (Read)`, else the generic layout is used.

`!work sync` replies at once `🔄 sync Azure Boards...` (t!), runs in the background (`Work::spawn`),
then posts: `✅ sync เสร็จ — 1 team · 6 sprint · 48 การ์ด (แม่ 12) · 130 คอมเมนต์ · 14.2 s · <url>`
or `❌ sync ไม่สำเร็จ: <reason>` (`🔑` wording reused for `AzdoError::Auth`); a partial run lists
the failed scopes. Not configured (`org_url`/`project`/`pat` empty, or no assignee) = one line naming
the missing key, no HTTP call.

### 3. HTTP API (`work_board_api.rs`, guard = `kanban_api::local_check`, same secret rules)
- `GET /work` page (`assets/web/work.html`, `include_str!`), `GET /work.js` (`assets/web/work.js`).
  Page response header: `Content-Security-Policy: default-src 'self'; script-src 'self'; style-src
  'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; frame-ancestors 'none'`.
  `blob:` (W2 review, 2026-11-29): an `<img>` cannot send `X-Api-Secret`, so with a secret set
  the page fetches each attachment image with the header and shows it as a blob URL.
- `GET /api/work/tree` -> `[{team, project, scope, synced_at, last_error, sprints: [{iteration_id,
  label, path, start_date, finish_date, time_frame, work_days, work_days_left}]}]`.
- `GET /api/work/board?scope=..&sprint=..` -> `{sprint, columns: [{name, total}], rows: [{item,
  total, cells: [[card...] per column]}], types: {name: {color, icon, states}}}`; `item`/`card` =
  id, type, title, state, assigned_name, remaining_work, effort, tags, priority, web_url.
- `GET /api/work/items/{id}` -> header fields, `layout` (AzDO layout or generic), `fields` (value per
  reference name; HTML fields sanitized), `relations` (parent/children/related with title and state
  when synced), `comments` (newest first, sanitized HTML).
- `POST /api/work/sync` -> starts `BoardSync::run` (409 when one is running), JSON content type
  required like every Kanban write.
- `GET /api/work/attachments/{guid}?name=..` -> streams `{org}/{project}/_apis/wit/attachments/{guid}`
  with the PAT, cached under `<data>/work_board/attachments/<guid>`; `guid` must parse as a UUID,
  the upstream host is always `org_url` (no URL parameter, so no SSRF).
- Sanitizer (`sanitize_html`, ammonia): allow text formatting, lists, tables, headings, `a[href]`
  (http/https/mailto, `rel="noopener noreferrer"`, `target=_blank`), `img[src|alt|width|height]`,
  `code`, `pre`, `blockquote`; drop scripts, `on*`, `style` except `color`/`background-color`/
  `text-align`/`font-weight`; `img src` pointing at `{org_url}/.../_apis/wit/attachments/<guid>` is
  rewritten to `/api/work/attachments/<guid>`; any other image source is dropped.
- Generic layout (no process layout): left section = Description, Repro Steps, System Info,
  Acceptance Criteria (only the ones the type has values or fields for); middle `Details` = Priority,
  Severity, Remaining Work, Effort, Tags, then every non-`System.*` field with a value labelled by its
  reference name's last segment; right = Related Work.

### 4. Page (`assets/web/work.html` + `work.js`, no build step)
Clean-room from the owner's screenshots: no AzDO code, CSS or copy is pasted; colours are Fluent UI
public tokens; type icons are the org's own SVGs fetched at sync.
- Layout: left sidebar 260px (brand `Saengharness Work`, tree Team -> Project -> Sp N, `Sync` button,
  `synced 3m ago`, last error in red); main = header + filter bar + grid; modal over the main area.
- Header: team name (20px semibold), tab strip with only `Taskboard` active, sprint picker
  (`Sp 6 v`), person picker (`Person: All` / names present on the board), right: date range
  (`16 Nov - 27 Nov`), `N work days` or `N work days remaining` (team `workingDays`, today counted),
  `Open in Azure DevOps` link to the sprint's taskboard URL.
- Filter bar: keyword (id/title/tags), Types, Person, States, Tags, Area, Parent Work Item — client
  side, multi-select chips, `x` clears all.
- Grid: header row `Collapse all` / `Expand all` toggle + one cell per column with name and total
  (`In Progress 28.25`). Column min width 220px, horizontal scroll. One swimlane per row:
  - expanded: `v` + the parent card in column 0 (width 200px) + child cards in their columns;
  - collapsed: one full-width line `> <type icon> <title>` (screenshot 03); state kept per sprint
    in `localStorage` `saengharness_work_collapsed`.
- Card: 4px left border in the type colour, type icon, **id** + title (3 lines max), state dot in
  the state colour + state name, initials avatar (colour hashed from the name) + name truncated,
  `sum_field` value right-aligned when non-null. Cards of `sync_assignee` and of others look the
  same (the AzDO board does not mark them). Click = modal; middle-click/ctrl = AzDO URL.
- Modal (screenshots 02, 04): 4px top-left type colour edge; caps label `PRODUCT BACKLOG ITEM 347942`
  (type name upper-cased); `id title` 20px; assignee avatar + name, `N Comments` (scrolls to
  Discussion), tag pills; right: `Open in Azure DevOps`, expand/close icons. Row 2: State (dot) and
  Reason; Area and Iteration; right `Updated by <changed_by>: <date>`. Body: the layout's sections
  as columns (3 on wide screens, 1 below 900px); each group = bold title + hairline; HTML controls
  render sanitized HTML in a scroll box (max 480px); field controls render `label` muted 12px over
  the value; empty value = muted `–`; hidden controls and contribution groups skipped; `Related
  Work` group lists Parent / Child / Related with type icon, id, title, state. Discussion (bottom of
  the first column): comments newest first, avatar, name, relative date, sanitized HTML. `Esc`
  closes; `#item-<id>` in the URL opens the modal.
- Palette (CSS vars; default follows `prefers-color-scheme`, toggle stored in `localStorage`
  `saengharness_work_theme`): dark bg `#1b1a19`, sidebar `#252423`, lane `#201f1e`, cell `#292827`,
  card `#323130`, line `#3b3a39`, text `#f3f2f1`, muted `#a19f9d`, accent `#0078d4`; light bg
  `#faf9f8`, sidebar `#f3f2f1`, lane `#ffffff`, cell `#f8f8f8`, card `#ffffff`, line `#edebe9`, text
  `#323130`, muted `#605e5c`, accent `#0078d4`. Font `"Segoe UI", "Leelawadee UI", system-ui`, 14px.
- Static labels in English (they mirror AzDO); column, state and type names come from the data.
- Refresh: after `Sync` the page polls `/api/work/tree` every 2 s until `synced_at` changes, then
  reloads the board; no background timer otherwise.

### 5. Config (`config.example.toml` `[azdo]`, read as `keys::NAME`)
- `sync_scopes = []` (D4), `sync_assignee = ""` (empty = `assignee`;
  both empty = `!work sync` refuses), `sync_sum_field = "Microsoft.VSTS.Scheduling.RemainingWork"`.

### 6. Logging (target `bot::work`, existing `log_level` switch)
- INFO `work-board: sync start` (scopes, assignee), `work-board: scope synced` (scope, sprints,
  items, parents, comments_read, ms), `work-board: sprint skipped` (name, reason), `work-board: sync
  done` (run id, totals, ms), `work-board: attachment cached` (guid, bytes).
- WARN `work-board: state not mapped` (type, state, column used), `work-board: layout unavailable`
  (type, status), `work-board: icon unavailable`, `work-board: parent unreadable` (child, parent).
- ERROR `work-board: scope failed` (scope, error chain; previous rows kept), `work-board: store write
  failed`, `work-board: attachment failed` (guid, status). The PAT is never logged.

## Implementation plan
Two items, serial (W2 reads W1's store API). Each item updates its docs in the same change.

- W1 sync + store (coder, `specialty: backend`). Files: `crates/bot/src/work/board.rs`,
  `crates/bot/src/work/board_sync.rs`, `crates/bot/src/work/azdo.rs` (new read calls, `api_url`
  variant), `crates/bot/src/work.rs` (`sync` arm, help, status line, `BoardSync` field),
  `crates/bot/src/lib.rs` (MIGRATIONS), `crates/bot/src/lifecycle/wiring.rs` (build `BoardSync`),
  `config.example.toml`, `crates/bot/tests/work_board.rs` (+ `mod` in `tests/all.rs`),
  `crates/bot/tests/azdo_fake/mod.rs` (new endpoints), docs `docs/work-board.md` (new),
  `docs/daily-work.md` (Commands), README index row.
  Tests (write first, see them fail): `sprint_filter_keeps_only_sp_n` (Sp 1, Sp 12 kept; Sp1, SP 1,
  Sprint 1, Sp 1a, Sp 0, `Sp 1 ` skipped); `sync_keeps_assigned_items_and_their_parents` (parent
  assigned to someone else and in another sprint is stored with role `parent`);
  `assignee_match_ignores_case`; `resync_drops_an_item_that_left_the_sprint`;
  `comments_reread_only_when_rev_changed`; `comments_follow_the_continuation_token`;
  `board_places_cards_by_column_mapping_and_falls_back_by_category`;
  `board_rows_are_parents_and_parentless_mine_in_rank_order`; `duplicate_sprint_names_get_the_phase_label`;
  `failed_scope_keeps_previous_rows`; `layout_403_falls_back_to_generic`;
  `work_sync_command_replies_and_posts_the_summary`; `work_sync_refuses_without_an_assignee`.
- W2 HTTP + page (coder, `specialty: frontend`). Files: `crates/bot/src/work_board_api.rs`,
  `crates/bot/src/lib.rs` (`mod`), `crates/bot/src/lifecycle/wiring.rs` (merge routes),
  `crates/bot/Cargo.toml` (`ammonia`), `assets/web/work.html`, `assets/web/work.js`,
  `crates/bot/tests/work_board_api.rs`, `crates/bot/tests/work_board_page.rs` (+ `mod`s),
  docs `docs/work-board.md` (HTTP, Page), `docs/web-routes.md`, `docs/openapi.yaml`. Tests: `board_endpoint_groups_rows_and_columns`, `item_endpoint_sanitizes_html`
  (`<script>`, `onerror=`, `javascript:` gone; attachment `img` rewritten; foreign `img` dropped),
  `attachment_route_rejects_a_non_uuid_and_never_takes_a_url`, `sync_endpoint_needs_json_and_409s_when_busy`,
  `guard_matches_kanban` (foreign Host 403, secret 401), `page_has_csp_and_no_inline_script`,
  `page_calls_only_known_api_segments`, `page_has_sidebar_grid_modal_and_filters`.

## Verification
- W1: `cargo test -p bot --test all work_board::` and `cargo test -p bot --test all daily_work::`
  (unchanged loop still green).
- W2: `cargo test -p bot --test all work_board_api::` and `cargo test -p bot --test all work_board_page::`.
- Both: `cargo xtask gate --only check-config`.
- Unverified until the owner runs it: a real `!work sync` against the owner's AzDO organisation (PAT
  scopes, the process layout permission, real HTML), and the page by eye in a browser next to the
  AzDO taskboard.

## As built (2026-11-29)
Deviations kept, each documented in [work-board](../work-board.md):
- CSP `img-src 'self' data: blob:`: with `SAENGHARNESS_API_SECRET` set, attachment images are fetched
  with `X-Api-Secret` and shown as blob URLs (an `<img>` cannot send the header).
- Attachment proxy upstream is org-level `{org_url}/_apis/wit/attachments/<guid>` (no project
  segment), so items from any `sync_scopes` project resolve.
- Type icons go to the page only as `data:image/svg+xml;base64` `<img>` URLs, never inline SVG.
- `Card.area_path` (Area filter); items response adds `html_fields`; `System.History` sanitized as
  HTML; generic layout carries `generic: true`; POST sync answers 400 when not configured;
  `!work sync` needs `AZDO_PROJECT` even with `sync_scopes` set.
- Types upsert keeps a stored icon/layout when a scope did not see the type; types, process id,
  icons and layouts are read once per project per run.
- Board: a `mine` card whose parent is itself only a card becomes a row; the unmapped-state WARN
  fires once per (type, state) until the next write; a collapsed lane also shows id and card count;
  the post-Sync poll also stops on a `last_error` change, capped at 15 minutes.
- Known ceilings (`ponytail:` in code): two POSTs in the same instant both pass `busy()` (the
  second run returns its own busy error, logged); attachments are held in memory with no size cap.
