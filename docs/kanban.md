# Kanban

Kanban store, HTTP API, runner, web page `web/kanban.html` and `prompts/kanban/*.md`. Plan: [architecture](architecture.md) `### Kanban`, `### HTTP security`.

## Where
- `crates/bot/src/kanban.rs`: store (`Kanban`, SQLite in `bot.db`), enums, `Config::from_settings`,
  `pick_next`, `bad_dependencies`, `render`, templates.
- `crates/bot/src/kanban_api.rs`: axum `routes(Arc<KanbanApi>)`, `guard` middleware, `PAGE`, `Hooks`
  trait (runner callbacks: Done, delete).
- `crates/bot/src/kanban_runner.rs`: `Runner` (loop, start/watch/finish, `!kanban` reply),
  `Host` trait (Discord/jobs/git side), `LiveHost` (real one), global `install`/`installed`.
  Thread open, bind, start, kill and the job await/timeout are [card-job](card-job.md), shared with `!work`.
- Assets (embedded with `include_str!`): `assets/web/kanban.html`,
  `assets/prompts/kanban/{in_progress,rework,done}.md`. Override per status:
  `<data>/prompts/kanban/<slug>.md` (`template_override`); `PUT /api/kanban/prompts/{status}` writes it.
- Wiring: `lifecycle/wiring.rs` (store, routes on the memory-API server, loop `BootLoop`, runner
  built in the commands closure); dispatcher arm `dispatch/commands.rs` `"!kanban"`.

## Store (`kanban.rs`)
- Tables `kanban_boards`, `kanban_cards`, `kanban_events`, `kanban_state` (`SCHEMA`, run through
  `crate::MIGRATIONS` on open). `kanban_state` keys: `fs_last_path` (`loop_enabled` is unread since ROADMAP §5.3: the switch is `loop_switch` row `kanban`, [card-job](card-job.md#migration)) (also the explorer's last path, [terminal](terminal.md#explorer)).
- Statuses `STATUSES`: Backlog, To Do, In Progress, Review, Done, Rework, Blocked. Priorities
  Urgent/High/Normal/Low; `commit_policy` repo_rules/none/commit/commit_push; `commit_status`
  Uncommitted/Committed/Pushed; `mode` do/plan_first.
- Validation: unknown column/enum/value = `KanbanError`, card needs non-empty
  title AND description. Owner cannot move a card into or out of In Progress (bot-owned).
- `pick_next`: To Do/Rework past `not_before` (created/`start_at` + `KANBAN_START_DELAY_S`),
  depends_on all Done, one running card per board, `KANBAN_MAX_PARALLEL` total; order priority
  then age.

## HTTP (`kanban_api.rs`)
- Same socket as the memory API ([memory-api](memory-api.md)), `memory_api::start_with(settings,
  db, |port| kanban_api::routes(..))`; port = `SAENGHARNESS_LOUNGE_PORT` (8766: cc-api/agy-api `base_url` pin it).
- Routes: GET `/kanban` (page); under `/api/kanban/`: GET `fs`, GET `meta`, GET/POST `boards`,
  PATCH `boards/{id}`, GET/POST `cards`, PATCH/DELETE `cards/{id}`, POST `cards/{id}/status`,
  POST `cards/{id}/start`, GET `cards/{id}/events`, GET/PUT `prompts/{status}`.
- `guard` = `kanban_api::local_check` (shared with [lounge](lounge.md)); order: Host and Origin must be loopback, or an IP literal on the port for a LAN peer (`lan::host_ok`, [web-routes](web-routes.md#lan); else 403); `SAENGHARNESS_API_SECRET` set = header
  `X-Api-Secret` required on `/api/kanban/*` (401 `{"error":"unauthorized"}`; `/kanban` page
  exempt; the page sends it as `X-Api-Secret`, leaving `Authorization` to the LAN Basic login); every non-GET needs `Content-Type: application/json` (415), DELETE included.
- PATCH refuses `status` and bot-owned fields (use `/status`). Done via `/status` calls
  `Hooks::card_done` once; DELETE of an In Progress card calls `Hooks::card_deleted` (kills job).

## Page (`assets/web/kanban.html`)
One self-contained file (inline CSS + JS, no build step, no new route). Look modelled on the
kanzo board (AGPL-3.0) from its public screenshots only, clean-room (2026-11-01): no kanzo code,
CSS, SVG, logo or copy is in this repo; never paste any. Spec:
- Layout: 3 panes. Left sidebar 260px (brand row + icon buttons, actions, `Boards` list,
  footer); main = board header + horizontal columns; right detail panel `#panel` 560px
  (`min(560px,100vw)`) slides over the board when a card opens, board stays visible to its left.
- Sidebar: brand `Saengharness Kanban`; icon buttons theme toggle + search; rows `New board`,
  `Prompts`; heading `Boards`; one row per board = folder icon (colour from a fixed 6-colour
  cycle by board id), name, open-card count right-aligned muted (open = not Done); active row
  has a filled rounded background. Footer: `refresh 5 s`, `Secret` button (hidden until a 401).
- Board header: board name (bold 20px), `N open cards` muted, repo-path chip (rounded pill,
  subtle fill, mono font, folder name only, full path in `title`).
- Columns: one per `meta.statuses`, 300px wide, rounded 14px, subtle fill, no border; header =
  status icon (outline circle per status colour; In Progress a filled-clock style dot) + name
  bold + count muted, `+` button right on Backlog and To Do (new card in that status). Drag a card
  onto a column = `POST cards/{id}/status`; the hovered column gets an accent outline.
- Card: white (dark: raised grey) rounded 10px, 1px hairline, no shadow; row 1 title (500) +
  `#id` muted right; row 2 first line of description, muted, one line ellipsis; row 3 chips:
  labels (grey pill), priority (Urgent red / High orange pill; Normal none; Low grey), commit
  status, `backend/model` muted; countdown + `Start now` when waiting; `Thread` link.
  In Progress cards are locked (no drag, default cursor).
- Detail panel: top row `KB-<id>` mono muted + board chip with a coloured dot; trash and close
  icon buttons right. Title as a borderless 22px input. Property grid (label column 140px muted):
  Status (pill select, `POST /status`; locked while In Progress), Priority, Backend, Model,
  Effort, Commit policy, Mode, Branch, Folder, Labels, Depends on, Timeout (minutes), Start at,
  Created / Updated as relative time (`3m ago`). Inputs borderless until hover/focus. Sections
  `Description` and `Acceptance` (auto-growing textareas), then `Activity  <n>`: events newest
  last as `actor · 3m ago` (bold actor, muted time) over `from -> to` + note. Sticky footer:
  `Save` primary (also Ctrl/Cmd+Enter), `Cancel`. New card = same panel, empty, title focused.
- Palette (CSS vars, `[data-theme=dark]` overrides; default follows `prefers-color-scheme`,
  toggle stored in `localStorage` `saengharness_kanban_theme`): light bg `#fbfbfa`, sidebar
  `#f5f5f4`, column `#f1f1ef`, card `#fff`, line `#e7e7e4`, text `#1f2328`, muted `#6b7280`,
  accent `#3b82f6`; dark bg `#0b0b0c`, sidebar `#000`, column `#141416`, card `#1c1c1f`, line
  `#2a2a2e`, text `#ececec`, muted `#8b8b93`, accent `#4f8cff`. Status colours: Backlog grey,
  To Do grey, In Progress blue, Review violet, Done green, Rework orange, Blocked red.
- Type: `Itim` (owner's font, kept) body 15px; ids/paths in `ui-monospace`. Radius 8-14px,
  generous padding (cards 12x14), 8px gaps.
- Keys (ignored while typing in a field): `n` new card, `/` focus search (filters the open
  board by id/title/description/labels), `Esc` closes search, dialog or panel; Ctrl/Cmd+Enter
  saves the panel.
- Kept from the old page: `#card-<id>` hash opens a card, status tips (`STATUS_TIPS`, Thai,
  hover on column headers), field tips (`hastip`/`data-tip`), required stars, folder picker
  `#fsDlg`, board dialog `#boardDlg`, prompts dialog `#promptDlg`, secret on demand, toast.

## Runner (`kanban_runner.rs`)
- `run_loop`: `block_orphans` once (In Progress at boot = Blocked, note `ORPHAN_NOTE`), then
  `tick` every `KANBAN_POLL_S`; skipped while `loop_enabled()` is off (persisted in `loop_switch`, `!kanban off/on`).
- `start_card`: render the template FIRST (bad override = Blocked, never In Progress), ensure
  thread (bound to repo/backend/model/effort), set In Progress, `Host::start_job`, `watch_job`.
- `watch_job`: result ok = Review, error = Blocked, `KANBAN_TIMEOUT_MIN` passed = kill + Blocked.
- Done: `finish_card` sends the done prompt (commit instructions per `commit_policy`) unless
  `none`, then `record_commit_status` from git (`commit_status`: dirty = Uncommitted, ahead of or
  no upstream = Committed, in sync = Pushed).
- `!kanban` (owner only, dispatcher arm needs `installed()`): `status` (default), `on`, `off`,
  `start <id>`, `web` (bare page URL, never the secret), `help`. Reply chunked (`chunk_text`).
- `KANBAN_ENABLED=false` = no loop; the command and HTTP routes still work.

## Settings
`KANBAN_ENABLED` true, `KANBAN_POLL_S` 20 (5..=3600), `KANBAN_START_DELAY_S` 180 (floor 0),
`KANBAN_MAX_PARALLEL` 1 (1..=8), `KANBAN_TIMEOUT_MIN` 120 (1..=1440), `SAENGHARNESS_API_SECRET` ""
(= no secret). Section `[kanban]` / `[saengharness] api_secret`. Details: [config](config.md).

## Logs (grep `kanban`)
- INFO `kanban: board created|card created|status changed|thread bound|card started|commit
  status|finalising|tick|loop switch|blocked orphan cards`, `cmd: kanban action=..`,
  `kanban-api: card deleted|template saved`, boot `kanban: loop off` (disabled).
- WARN `kanban-api: rejected reason=host or origin|secret|content-type` (who hit what),
  `kanban: card blocked reason=..`, `kanban: done job timed out`, `kanban: diff stat failed`,
  `kanban-api: no runner ...`, boot `kanban: disabled` (store failed to open).
- ERROR `kanban: start failed|tick failed|block failed|card update failed|git task failed`,
  `kanban-api: store failed|template write failed`.

## Gotchas
- `LiveHost::git` uses `verify_gate::git`, not `SystemGit::run`: `SystemGit::run` returns `None`
  on empty stdout, so a clean `git status --porcelain` looked like a git failure and
  `commit_status` was never recorded (confirmed, caught by S8.3).
- Port 0 (memory API failed to bind) gives dead `page_url` links; runner reads the bound port
  from the slot set by `start_with`.
- Thread links need the guild (`Out::guild_of` on the main channel); unknown = no link.

## Tests
- `crates/bot/tests/kanban.rs` (store), `kanban_api.rs` (routes, guard), `kanban_page.rs`
  (page statics; `page_has_sidebar_panel_theme_and_keys` pins the [Page](#page-assetswebkanbanhtml) layout), `kanban_runner.rs` (runner on a fake `Host`), `jobs.rs`
  `a_watched_job_hands_its_result_to_the_watcher` (`Jobs::start_watching`).
- Smoke S8.3 `tests/smoke_kanban.rs` `kanban_page_api_round_trip_and_status_reply`: real server
  on 8766, page, 401/415, card round trip, real git `commit_status`, `!kanban status` posted to the
  test channel; asserts the page has `#panel`. Unverified live: page clicks/drag/keys in a real
  browser (checked by eye once in headless Chrome on a mock API, 2026-11-01), `LiveHost` threads/jobs, dispatcher arm in a real client.
