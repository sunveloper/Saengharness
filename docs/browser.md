# browser — real-Chrome sub-agent over CDP

Status: done (2026-10-27, [done-log](done-log.md) `B1`–`B8`; real input, dialog handling and the
extra actions 2026-10-28). Code: `crates/harness/src/tools/browser.rs`; tests:
`crates/harness/tests/tools_browser.rs`; live smoke `tests/smoke_browser.rs`.

## Design (owner gate A, 2026-10-27)
- The Antigravity `/browser` flow: a slash command starts a sub-agent that drives the
  owner's running Chrome. Here: Rust CDP client, no Node, no MCP.
- One tool `browser`, `action` enum (`browser::actions()`, every turn): `pages`, `open`,
  `navigate`, `snapshot`, `click`, `type`, `press`, `eval`, `screenshot`, `download`, `switch`,
  `wait_for`, `scroll`, `hover`, `click_at`, `select_option`, `refresh`, `close`. Only agent
  `browser` gets it (`tools::all_for` gates on the run's own `--agent`, nested or not; the main
  agent's tool set and schemas stay small), unless the thread unlocked 🧭 Browser Tool with
  `!tool on` (owner 2026-11-06): then the main agent gets `browser` + `browser_setup`
  ([dispatch](dispatch.md#tool)).
- `!browser <task>` (the command port, [dispatch](dispatch.md)): one harness turn whose prompt
  tells the main agent to call `agent {agent: "browser"}` — the `agent` tool's `agent` arg picks
  the child's agent; anything but the harness backend is refused before a job is queued (only
  harness has the `agent` tool). The normal job flow posts the answer. Delegation rules: see
  [Browser agent prompt](#browser-agent-prompt-owner-gate-b-2026-11-15).
- Domain allowlist on `open`/`navigate` (owner, 2026-10-27): `[browser] allowed_domains` csv
  ([config](config.md)), subdomains included, http/https only, empty = deny all (fail closed);
  an entry `*` = every host, the shipped default since owner 2026-11-05 (`check_url`; the
  scheme rule still holds). `!browser status` shows `Allowed domains: * (every host)`. Tests
  `tools_browser::a_star_allowlist_admits_every_host_but_still_checks_the_scheme`, smoke S11.134.
  Clicks are not gated. The list reaches the turn as `SAENGHARNESS_BROWSER_ALLOWED_DOMAINS`.
- `uid` is a **string** (owner gate A, 2026-10-28): the CDP snapshot's number as text (`"12"`; a
  copied `uid=12` token still resolves) or a bsk `@eN` ref once the bsk transport exists.
  `parse_browser` also accepts a JSON number so older callers keep working; `uid_number` is the
  CDP-only parse and returns `None` for a bsk ref.
- Transport (owner gate, 2026-10-28; `lightpanda` added 2026-11-01, `moli` 2026-11-14 (first in `auto` under `headless_first`): [Moli](#moli-headless-first---lite-2026-11-14), [Lightpanda](#lightpanda-opt-in-transport-2026-11-01)): `[browser] transport = "auto" | "bsk" | "cdp"` reaches the
  turn as `SAENGHARNESS_BROWSER_TRANSPORT`; `choose_transport` resolves it once per turn and the reply
  line says which one ran (`page=<id> <url> via bsk|cdp`). Unset = CDP (a direct `harness run`
  never probes bsk); `cdp` = never bsk; `bsk` forced without a ready CLI errors with the install
  hint instead of falling back; `auto` = bsk when `bsk status --json` lists a connected browser,
  else CDP, and the CDP side falls back to a launched Chrome on its own ([Launch](#launch-browser-launch-2026-10-28)).
  A machine without bsk therefore keeps working through CDP or launch.
- bsk discovery: `[browser] bsk_path` -> `bsk` on PATH -> `<home>/.local/bin/bsk[.exe]`. The
  transport starts one session per turn (`session start --json --no-focus`) and stops it when the
  tool state drops.
- bsk actions (2026-10-28; all 16 wired 2026-10-29): `pages` (`tab list --scope agent`, so the
  owner's own tabs stay out of the agent's view), `open`/`navigate` (`navigate`, allowlist
  checked first), `snapshot` (bsk's VOM text with `@eN` refs + `N ref(s)`), `click` (`click
  @eN`), `type` (`fill --value`, replaces the old value), `press` (`press`), `eval`
  (`evaluate`), `screenshot` (`screenshot --out <session dir>/screenshot-<n>.png`), `wait_for`
  (`wait-for-element --selector --timeout <ms>ms`; a **text** wait polls `evaluate` body-text
  probes every 200 ms - bsk has no native text wait), `scroll` (`wheel --delta-x/--delta-y`),
  `hover` (`hover <handle>`, bsk's own settle), `select_option` (`select --value`; bsk matches
  option values only, so on a miss the tool resolves the option text through `get-html` and
  retries with that value), `refresh` (`reload --wait-until load`), `close` (`tab close <tab>`,
  drops the page like CDP), `click_at` (`evaluate` dispatching synthetic
  mousedown/mouseup/click at the point - bsk has no viewport-pixel click, the reply marks it
  `synthetic`). Handles: `@e3` stays, `e3`/`12` gain their `@`, anything else is passed as a
  CSS selector (`bsk_handle`).
- bsk verified live 2026-10-28: CLI 0.3.3 (`~/.local/bin/bsk.exe`), daemon `bsk daemon start
  --foreground` (a Job-Object-restricted host cannot start it detached, os error 5), extension
  0.3.3 auto-connected (chrome 155, instance `67ef240d`); `smoke_browser::
  the_browser_agent_drives_the_owner_browser_over_bsk` drives the owner's real Chrome over bsk
  (open -> snapshot of the local page, 1.1 s) and skips with a printed reason when bsk or the
  daemon/extension is missing.
- Snapshot format (from chrome-devtools-mcp `SnapshotFormatter.js`): one line per a11y node,
  `uid=<n> <role> "<name>"`, unignored nodes with a non-blank name, tree order, flat (no
  indentation), capped at 300 lines; `uid` maps to the node's `backendDOMNodeId` for
  `click`/`type`/`hover`/`select_option` (`DOM.resolveNode` + `Runtime.callFunctionOn`). A
  snapshot replaces the map: take a fresh one after every navigation.
- Real input (owner gate, 2026-10-28): `click`/`hover` scroll the element to the viewport centre,
  read its `getBoundingClientRect()` centre and dispatch real `Input.dispatchMouseEvent`
  (`mousePressed`+`mouseReleased`, or `mouseMoved` for hover), so hit-testing, overlays and
  trusted-event handlers behave as for a person; only an element **without a box** falls back to
  `element.click()` (the reply says `JS click`). `type` focuses, selects the old value and then
  `Input.insertText`s, so the old text is replaced and the page sees an `input` event. `press`
  takes one key with optional `Ctrl+`/`Alt+`/`Shift+`/`Meta+` prefixes and types nothing while a
  chord modifier is held.
- Dialogs (2026-10-28): `Page.javascriptDialogOpening` is accepted inside `Cdp::call` while a
  command waits for its reply, and between actions by `State::pump_dialogs`; each dialog adds a
  `dialog <type> "<message>" auto-accepted` line to the reply. Needed because an `alert` blocks
  the page's thread: the command that raised it never answers until the dialog is answered.
- Every reply starts with `page=<targetId> <url>` (url from `Target.getTargetInfo`; `page=none`
  with no page open), so the agent never guesses which tab the last action touched.
- Extra actions (2026-10-28): `wait_for` (body text or CSS selector, polled every 200 ms, default
  10 s, max 20 s), `scroll` (mouse wheel at the viewport centre; `dx`/`dy`, `dy` defaults to 600),
  `hover`, `click_at` (viewport x,y: canvas/WebGL surfaces), `select_option` (option text or
  value, then `input`+`change` events), `refresh` (`Page.reload` + load event), `close`
  (`Target.closeTarget`; drops the page and the uid map).
- No action gate (owner gate B, 2026-11-15; was a `!browser`-only env gate since 2026-10-28,
  removed): a browser agent has every action whether `!browser` or the main agent started it.
  The main agent's own tools did not grow: `browser` still rides only agent `browser` or an
  unlocked thread. `harness_turn::browser_turn` (the `BROWSER_PROMPT_PREFIX` prefix) now only
  feeds `browser_lite` (the `--lite` env). Tests `tools_browser::every_turn_gets_every_browser_action`,
  `wait_for_scroll_refresh_click_at_and_close_reach_cdp`; smokes S11.11 (CDP, no marker env), S11.94.
- Env ([config](config.md)): `SAENGHARNESS_BROWSER_ALLOWED_DOMAINS` (the csv),
  `SAENGHARNESS_BROWSER_ACTIVE_PORT` (`[browser] active_port` override; blank = Chrome's default
  user-data dir `%LOCALAPPDATA%\Google\Chrome\User Data\DevToolsActivePort`).
- Connection: lazy (the first action connects), one flat websocket to the browser target,
  page sessions via `Target.attachToTarget{flatten:true}` + `Page.enable`; `navigate` waits
  for `Page.loadEventFired` up to 10 s and notes when it was not seen. A dead connection drops
  the state; the next action reconnects.

## Browser agent prompt (owner gate B, 2026-11-15)
- The Antigravity `/browser` subagent's prompt rules (`C:/1/_Tools/browser`
  `browser/strings.md`, read-only): a clear return condition, no invented preferences (variant,
  size, colour, tier), pause -> the main agent asks the user -> `send_message` the same agent
  (same tab), an idle agent costs nothing (never kill it; reuse it on the same site).
- Agent `browser` system prompt (`harness::prompt::build_for`, `BROWSER_IDENTITY` +
  `BROWSER_RULES`): "You are a browser agent"; return once the condition is met; a missing
  preference, a login or a clarification = stop and make the question the final answer (choices,
  page); on headless, `switch` to chrome before calling a login a blocker. No
  `# Working with the user` section (ask_user, `<send_file>`, followups, skills, owner commands).
- No `ask_user` tool for agent `browser` (owner 2026-11-15, `tools::all_with`): the question can
  only come back as the final answer. The main agent keeps it (also with `!tool on browser`).
  A stray call gets the loop's `Tool \`ask_user\` is not currently available` reply.
- Why the question goes back as the answer: a child's `ask_user` writes `pending_ask.json` in its
  own `agents/<name>/` dir and its `ask_user` event goes to `agents/<name>/events.jsonl`; the bot
  reads ask events from the top-level run's stdout only (`harness_turn` -> `harness::ask_events`),
  so it never reached the owner (no card), and the child's turn ended on "wait for the user".
  Reading the child's events file is out of scope (owner gate B); since the tool is gone a child
  cannot write one.
- Main agent side: `commands::BROWSER_PROMPT_PREFIX` (the `!browser` turn) and the `agent` arg /
  `send_message` descriptions (`tools/agents.rs`): an answer that is a question -> `ask_user` (the
  top-level ask: owner's card) -> next turn `send_message` that agent the answer (same session,
  same tab, its logins); never a second browser agent for the same task; idle = no cost.
- Tests: `system_prompt::the_browser_agent_gets_the_browser_identity_and_rules`,
  `tools_agents::the_agent_schemas_carry_the_browser_reuse_rules`,
  `tools_agents::the_browser_agent_has_no_ask_user_and_the_main_agent_keeps_it`,
  `commands::the_browser_prefix_carries_the_delegation_rules_and_ends_at_the_task`; smokes S11.94
  (prompts + action set a spawned child gets), S11.173 (pause -> top-level ask -> resume).
- Unverified: a real model following the rules (smokes script the model); the owner's card click
  on that ask (real client).

## Screenshots and downloads
- `screenshot`: `Page.captureScreenshot` png written to `<session dir>/browser/screenshot-<n>.png`
  (read_files the path to view it).
- `download {uid, dir, timeout_ms?}` (2026-11-01, owner order): click `uid` and save the file
  into `dir` (relative = against the turn's cwd; created when missing; a file there = error).
  Name = the page's suggested name through `safe_file_name` (last path segment, `<>:"|?*` and
  controls -> `_`, blank/dots -> `download`), then `free_name` (`report (1).bin` when
  `report.bin` exists: never overwrites). Timeout default 120 s, max 600 s.
  - CDP: `Browser.setDownloadBehavior {behavior: allowAndName, downloadPath: dir, eventsEnabled}`
    -> `click_uid` (the `click` path) -> `State::wait_download` reads `Browser.downloadWillBegin`
    (guid, `suggestedFilename`) + `Browser.downloadProgress` `completed`/`canceled` (frames seen
    inside `Cdp::call` are kept in `Cdp::downloads`) -> rename `<dir>/<guid>` -> reset
    `{behavior: default}` always (a failed reset is appended as `Warning:`).
  - bsk: `bsk download <ref> --timeout <ms>ms --session <id> --json --out <dir>/.saengharness-download-<pid>.part`
    (bsk 0.3.3: `--out` is a FILE path, its folder must exist, an existing file fails without
    `--overwrite`), then rename to the JSON `suggested_filename`.
  - Reply: `Downloaded <path> (<bytes> bytes).` Errors: `No download started within <n>s of the
    click - ...`, `Download <name> still running after <n>s - raise timeout_ms`,
    `Chrome canceled the download`.
  - Tests: `tools_browser::download_saves_into_the_named_folder_over_cdp` (fake CDP; red by
    mutation: no `free_name` overwrote the owner's `report.bin`),
    `download_helpers_keep_the_file_inside_the_folder`, `download_needs_a_uid_and_a_folder`,
    `a_click_that_starts_no_download_times_out_and_resets_the_folder`, the bsk
    stub step in `the_bsk_run_path_answers_for_every_extra_action`. Smokes S11.95 (CDP), S11.96
    (bsk) in `tests/smoke_browser_download.rs`.

## Setup status (`!browser status` + `browser_setup`, owner gate C, 2026-10-29)
- One check, two callers: `common::browser_status::probe(&Inputs) -> Status`, `Status::render()`
  (English, one fact per line, then `Fix:` lines). Read-only: bsk runs only `--version` and
  `status --json` with `BSK_AUTO_START=0` (10 s cap each, no console window); the CDP side reads the
  port file and makes a 1 s TCP probe; nothing is started, installed or written.
- `Inputs` = the seven `[browser]` values: `transport`, `bsk_path`, `active_port`, `launch`,
  `chrome_path`, `allowed_domains`, `bsk_daemon` (turn env `SAENGHARNESS_BROWSER_BSK_DAEMON=1`). Bot: `dispatch::commands::browser_inputs(&Settings)` at boot
  (`Commands.browser`). Harness: `tools::browser::setup_inputs()` from the turn env
  (`SAENGHARNESS_BROWSER_*`, the same values `Backends::run_harness` sends).
- Report lines: `Transport: <bsk|cdp|none> (configured <auto|bsk|cdp>)` (`Status::effective`, same rule
  as `choose_transport`: forced wins, `auto` = bsk with a connected browser, else CDP when the port
  listens or `launch` + a Chrome exist), `bsk:` path + version or not found, `bsk daemon:` up with N
  browser(s) / down (bsk's own `message`, cut at the first `;`), `CDP:` no file / unreadable / port
  closed / port listening, `Launch:`, `Allowed domains:` (empty = every open/navigate refused).
- `!browser status` (case-insensitive arg): any backend, no turn queued, one message
  `🧭 **browser status**` + the report in a `text` block. Other `!browser <task>` rules unchanged.
- `browser_setup {action: "status" | "install", reason?}`: only agent `browser` gets it (next to
  `browser`; `tools::all_for`); any other action, a non-string `reason` or an unknown key is a
  schema error. `status` equals `!browser status` on the same inputs (smoke S11.19); `install`:
  [Install](#install-browser-install--browser_setup-install-owner-gate-c-2026-10-30).
- Extra `Fix:` lines: bsk missing (transport not `cdp`) -> `install bsk <PIN.version>: ...`; bsk
  found at another version -> `update bsk to <PIN.version>: ...`; daemon down -> set
  `[browser] bsk_daemon = true` or run it by hand; with `bsk_daemon` on, the down line ends
  `, the bot restarts it` and no daemon fix is listed.
- Shared helpers moved to `common::browser_status` (harness re-exports): `active_port_ws_url`,
  `port_of`, `browsers_connected`, `find_bsk` (`bsk_exe`), `find_chrome` (`chrome_exe`),
  `active_port_path`.
- Tests: `crates/common/tests/browser_status.rs` (fake bsk script checks `BSK_AUTO_START=0`, a real
  TCP listener, every report line), `crates/harness/tests/tools_browser.rs::browser_setup_reports_the_turn_env_and_rejects_other_input`,
  `crates/bot/tests/commands.rs::browser_status_reports_setup_without_a_turn`.

## Install (`!browser install` + `browser_setup install`, owner gate C, 2026-10-30)
- Pin: `common::browser_status::PIN` {version `0.4.0`, url `.../cli-v0.4.0/bsk-v0.4.0-x86_64-pc-windows-msvc.zip`,
  sha256 `6feeb22e...b2677`} from the release's `version.json`. Upgrade = a commit changing the
  three values. `pin_for_this_os()`: Windows x64 only; elsewhere `Err` naming `INSTALL_GUIDE`.
- Target: `bsk_target(bsk_path)` = the found exe (replaced), else `<home>/.local/bin/bsk.exe`.
- Nothing installs without the owner's ✅. Card (`bot::bsk_setup::card`, normal message, never
  ephemeral): `` `<current|not installed>` → `bsk <version>` ``, URL, sha256, target, the agent's
  `> reason`, buttons `saengharness:bsk:ok` / `saengharness:bsk:no` (router kind `bsk` ->
  `bsk_setup::click`). A click strips the buttons first (one install per card).
- Two ways to the card:
  - `!browser install [moli]` (any backend, no turn): `Commands.bsk` (`bsk_setup::Setup`) posts
    it (`install_tool`; `moli` = the [Moli](#moli-headless-first---lite-2026-11-14) pin), or
    `❌ <bsk|moli> install: <reason>` when no install applies.
  - Agent: `browser_setup {action: "install", reason}` writes `{"reason"}` to the file named by
    env `SAENGHARNESS_BSK_INSTALL_REQUEST` (`bsk_setup::REQUEST_ENV`, = `<session dir>/bsk-install-request.json`;
    sub-agents inherit it) and tells the model to wait for the owner. No env (direct run) = a
    "ask the owner to run `!browser install`" reply. After the turn `harness_after` takes the file
    (`take_request`, removed), `Backends::take_bsk_request` hands (reason, `bsk_path`) to the job, which
    posts the card after the answer and sent files (`Jobs::post_bsk_card`). A closed thread drops it.
- ✅ (`Setup::approve`): stop the supervised daemon -> `download` (300 s, 64 MB cap) ->
  `install_asset`: sha256 mismatch = `sha256 mismatch: got .., pinned .. — nothing installed`
  (nothing written); `bsk.exe` from the zip (any depth); write `<name>.new`; old exe ->
  `<name>.old` (a stale `.old` is replaced; Windows allows renaming a running exe); new -> target;
  `--version` must give `PIN.version`, else the new exe is removed and the old one restored
  (`... expected 0.4.0 — the old one is back`). Then the daemon resumes; one result line
  `✅ ติดตั้ง `bsk 0.4.0` แล้วที่ `<path>` (เดิม `<old|none>`)` or `❌ ติดตั้ง bsk ไม่สำเร็จ: <why>`.
- The Chrome extension cannot be installed by a program (see [Launch](#launch-browser-launch-2026-10-28)): the owner
  updates it in Chrome. bsk 0.4.0 daemon + extension 0.3.3 still connect (daemon logs
  `browser protocol minor drift`, 2026-10-30).
- Daemon (`[browser] bsk_daemon = true`): boot loop `bsk_setup::supervise` keeps
  `bsk daemon start --foreground --daemon-idle 8760h` as a bot child (no console, killed on drop).
  Exit -> wait `next_backoff` (5 s doubling to 300 s; a run >= 60 s resets) and restart; a daemon
  another process holds (`daemon lock ... already held`, exit 2) is a short run, so it backs off.
  Not a scheduled task (the startup task is owner-only).
- Tests: `crates/bot/tests/bsk_setup.rs` (sha gate, zip pick, swap + rollback, card text, request
  file, download errors, backoff, supervisor restart/stop on a fake bsk),
  `commands.rs::{bsk_card_clicks_strip_the_buttons_and_answer, browser_install_card_uses_the_setup_pin}`
  (loopback asset), `jobs.rs::a_bsk_install_request_posts_the_card_after_the_answer`,
  `harness_rollover.rs::a_bsk_install_request_file_is_stashed_once`,
  `bsk_setup.rs::the_setup_card_reads_the_current_exe`,
  `harness/tests/tools_browser.rs::browser_setup_install_writes_the_request_and_installs_nothing`.
  Smoke S11.27.
- Owner machine 2026-10-29: bsk 0.3.3 at `~/.local/bin/bsk.exe`, daemon down, CDP port 9222
  listening, `allowed_domains` empty in the shipped config.

## Launch (`[browser] launch`, 2026-10-28)
- When the configured `DevToolsActivePort` is missing, unparsable, or nothing listens on its port,
  and `[browser] launch` is on, the tool starts Chrome itself: `--remote-debugging-port=0
  --user-data-dir=<profile_dir> --no-first-run --no-default-browser-check [--headless=new]
  about:blank`. A non-default profile dir is also why Chrome never asks for the remote-debugging
  Allow click.
- Keys: `[browser] launch` (bool), `chrome_path` (blank = `%ProgramFiles%\Google\Chrome\Application
  \chrome.exe`, `%ProgramFiles(x86)%\…`, `%LOCALAPPDATA%\…`, or `google-chrome`/`chromium` on
  PATH), `profile_dir` (blank = `<data>/browser-profile`). The bot sends them as
  `SAENGHARNESS_BROWSER_LAUNCH`, `_CHROME`, `_PROFILE`; `SAENGHARNESS_BROWSER_HEADLESS=1` adds
  `--headless=new` (a server, or the smoke).
- The tool kills the Chrome it started when its state drops (the harness turn ends); the profile
  dir stays, so a login made once survives. First action pays the launch (poll up to 15 s for
  `DevToolsActivePort`). Verified live by
  `smoke_browser::the_tool_starts_its_own_chrome_when_no_port_answers`.
- Not done (2026-10-28 decision, owner gate): a second transport over the BrowserSkill `bsk` CLI
  (extension `hhcmgoofomhgciiibhipgmgkgnoenaoi` 0.3.3 is installed in the owner's Chrome, but the
  `bsk` binary/daemon is not on this machine). It would need `bsk session start/navigate/observe/
  screenshot/stop` called per action, and it is the only path that drives the owner's real profile
  without any CDP consent; CDP stays primary until it exists.

## Own Chrome (`[browser] own_chrome`, owner gate A, 2026-11-15)
- Owner: "the Allow dialog every time; I only want to type `!browser`". Default `true`.
- `OWN_ENV` (`SAENGHARNESS_BROWSER_OWN=1`, bot `harness::BROWSER_OWN_ENV`): `State::port_file` never
  reads `active_port` / the owner's Chrome. A Chrome already serving on `<profile_dir>/
  DevToolsActivePort` (`live_port_file`: parse + 1 s TCP probe) is reused (INFO
  `op=browser.own.reuse`); else `launch_own_chrome` starts one ([Launch](#launch-browser-launch-2026-10-28)
  args, visible unless `SAENGHARNESS_BROWSER_HEADLESS=1`; INFO `op=browser.own.launch pid=`). Failure:
  `starting the bot's own Chrome failed: <why>` (ERROR log), no fallback to the owner's Chrome.
- Lifetime: the tool never kills it (unlike `launch`, which kills on state drop). It sits in the
  harness run's Win32 job, which `runner` leaves open after a normal exit (`std::mem::forget`), so
  it outlives the turn; `!kill`, a bot restart or exit ends it; the next turn starts one on the
  same profile (logins kept). Tab reuse (below) then lands in the same tab.
- Logins: the owner logs in once in that window (profile `<data>/browser-profile` unless
  `profile_dir`); the owner's own Chrome profile is not used.
- `!browser status`: `Own Chrome: on (the bot's profile, no Allow dialog)`; CDP counts as ready
  when a Chrome exe is found, whatever the owner's port says; none found = `Fix: set [browser]
  chrome_path`.
- Tests: `tools_browser::own_chrome_never_connects_to_the_owners_port`,
  `browser_status::own_chrome_is_ready_without_the_owners_port`; smoke S11.171.

## Moli auto-install (`!browser <task>`, owner gate A, 2026-11-15)
- `Commands::browser`: before queuing, `Setup::moli_missing(lite)` = the turn would start on
  Moli (`--lite`, `transport = "moli"`, or `auto`/blank + `headless_first`), a pin exists and
  `find_moli` finds no file. Then it says `⏳ ติดตั้ง Moli (headless browser) ก่อนเริ่มงาน…`, runs
  `Setup::approve(Tool::Moli)` (the ✅ path: sha256 pin check, `--version` check, rollback) and
  posts its result line; no card. The task is queued either way (a failed install = the turn
  falls back to the normal order). INFO `op=browser.moli.auto_install`.
- Boot (owner gate A, 2026-11-18; job `5640521d`: a browser sub-agent the model started got
  `moli unavailable ... (owner)` every run, since only `!browser` installed): `lifecycle::wiring`
  pushes one boot loop `Setup::install_moli_if_missing` = same `moli_missing(false)` check, then
  `approve(Tool::Moli)` (pin + sha256, no card, nothing posted). Covers sub-agents and `!tool on`.
  INFO `op=browser.moli.boot_install` (`outcome=skip` or `installing`), then `bsk-setup: installed`
  / WARN `install failed` (next boot retries). Test `bsk_setup::boot_installs_a_missing_moli_only_when_a_turn_would_start_on_it`; smoke S11.189.
- `!browser install moli` (card) still exists for a manual reinstall.
- Tests: `commands::browser_task_installs_a_missing_moli_without_a_card`; smoke S11.172 (real pin).

## Connection
- `active_port_ws_url(text)`: `<user-data-dir>/DevToolsActivePort` line 1 = port, line 2 =
  `/devtools/browser/<id>` -> `ws://127.0.0.1:<port><path>`. Chrome writes the file when remote
  debugging is on (`chrome://inspect/#remote-debugging`). Windows default user-data dir:
  `%LOCALAPPDATA%\Google\Chrome\User Data`.
- Preflight (2026-10-28): before connecting, `State::cdp` reports which step is missing instead of
  a bare read error — no `DevToolsActivePort` -> "open chrome://inspect/#remote-debugging and turn
  on Enable remote debugging" (the owner does that once per Chrome session); a file that does not
  parse -> delete it and turn the toggle on again; a file whose port nothing listens on
  (`port_open`, 1 s TCP probe) -> "Chrome is closed, or its remote debugging is off"; a handshake
  that outlives `HANDSHAKE_TIMEOUT` -> "click Allow" (Chrome's per-connection consent, no API can
  press it). The tool never installs anything into Chrome: the CDP path needs no extension.
- What the flow cannot do (confirmed 2026-10-28): an agent cannot turn the toggle on, cannot press
  Chrome's Allow, and cannot install an extension into branded Chrome (137+ dropped
  `--load-extension`; a store install needs a click unless an enterprise policy forces it). Owner
  machine state that day: Chrome 155/156, `DevToolsActivePort` present with port 9222 listening,
  the BrowserSkill extension installed in the Default profile.
- Allow dialog (owner 2026-11-15, "it shows every time"): Chrome asks once per new CDP
  connection to the owner's own profile, and each harness run (every `send_message` to a browser
  sub-agent) opens one. No code can press it. What avoids it: (1) headless first (Moli; on this
  machine `!browser install moli`, it was not installed 2026-11-15); (2) the bsk transport
  (extension, no CDP consent): `[browser] bsk_daemon = true` and `!browser install` (bsk 0.4.2 vs
  extension 0.5.0 = `version_skew`, its `evaluate` answered `permission_denied` 2026-11-15);
  (3) `[browser] launch = true` with a dedicated `profile_dir` (own Chrome, no dialog, logins
  made once in that profile stay). Owner picked (3) as the default: [Own Chrome](#own-chrome-browser-own_chrome-owner-gate-a-2026-11-15).
- Tab reuse (owner 2026-11-15, "many tabs, no idea which is used"): `open` without a page reuses
  the tab its agent session opened before (`<session dir>/browser/tab`, `reuse_or_create_tab`)
  while `Target.getTargets` still lists it; a closed one gets a new tab, remembered
  (INFO `op=browser.tab.reuse target alive`, WARN `op=browser.tab.keep` when unwritable). Was a
  new tab per run. Test `tools_browser::open_reuses_the_sessions_tab_and_replaces_a_gone_one`,
  smoke S11.170. CDP side only (bsk/Moli unchanged).

## Moli (headless first, `--lite`, 2026-11-14)
- Moli (github.com/lexmount/moli, Apache-2.0/MIT, own V8 + Stylo + Taffy kernel, native Windows exe)
  as `[browser] transport = "moli"`; owner gate B 2026-11-14: `!browser --lite <task>` = Moli
  (was Lightpanda), Lightpanda stays a selectable transport.
  Evidence: [spikes](spikes.md#moli-over-cdp-2026-11-14-owner-gate-a) (17/17 actions over CDP).
- Headless first (owner 2026-11-14): `[browser] headless_first = true` (default) makes an `auto`
  turn start on Moli; the model moves to Chrome itself with the base action `switch {engine:
  "chrome"}` (also `"headless"` back) when a site needs a login, shows a bot check or fails.
  Every Moli reply outside `--lite` ends with `HEADLESS_HINT` (a once-only hint was forgotten by
  live DeepSeek, which asked the owner instead). `switch` = `State::reset_wire` (kills our Moli,
  drops CDP link/page/uids/bsk session; a launched Chrome stays) then `State::start` on the normal
  order (`auto`; a `cdp`/`bsk` setting stays), reply `Switched from <a> to <b>.\nNo page is open:
  call open with the url, then snapshot.` Refused in a `--lite` turn (headless only). `false` =
  `auto` is bsk -> CDP as before. Env `SAENGHARNESS_BROWSER_HEADLESS_FIRST=1`.
- Pick: `headless_wanted(setting, lite, headless_first)`: `lite` -> Moli whatever the setting; else
  `moli` / `lightpanda`; `auto` + headless_first -> Moli; else `None`. Failure to start -> `fallback_setting` (`moli`/`lightpanda` -> `auto`),
  first reply carries `moli unavailable (<why>); using the normal order (transport <t>)`, once.
- Start (`start_moli`): reuse a Moli already answering `/json/version` on `moli_port`
  (`moli_ws_url`: needs the `Moli-Version` key, Moli reports `Browser: Chrome/...`); port held by
  something else -> `port <n> is taken by something that is not Moli: set [browser] moli_port`;
  else spawn `Program::Moli` (`common::process`, no window) with `moli_args` =
  `serve --layout --host 127.0.0.1 --port <n>` (`--layout`: real boxes for `click_at`/screenshot),
  wait up to 15 s; killed when the tool state drops. Exe: `find_moli(moli_path)` = configured path,
  else `moli` on PATH, else `%LOCALAPPDATA%/Moli/bin/moli.exe`; none -> `moli is not installed:
  `!browser install moli` (owner), or set [browser] moli_path`.
- All actions run (no gate); reply line `via moli`. `wait_for` text also checks
  `document.body.textContent` (Moli's `innerText` misses nodes added after load; the bsk text wait
  too).
- Keys: `moli_path` (default `""`), `moli_port` (default 9340; Chrome owns 9222 = Moli's own default,
  so the port is always passed). Turn env `SAENGHARNESS_BROWSER_MOLI`, `SAENGHARNESS_BROWSER_MOLI_PORT`.
- Install: `!browser install moli` -> the [Install](#install-browser-install--browser_setup-install-owner-gate-c-2026-10-30)
  card/flow with `common::browser_status::MOLI_PIN` {`1.1.24`, `.../v1.1.24/moli-x86_64-pc-windows-msvc.zip`,
  sha256 `e57f7605...94b4f3b0` = GitHub's asset digest}, target `moli_target(moli_path)`, exe picked
  as `moli.exe` at any zip depth (`exe_from_zip(.., Tool::Moli)`), version check `moli --version`.
  Buttons `saengharness:bsk:ok:moli` / `saengharness:bsk:no:moli` (`click_action` -> `(ok, Tool)`); no
  daemon stop/restart for Moli. `Pin.tool` (`Tool::{Bsk, Moli}`) carries exe names, label, target.
  The agent's `browser_setup install` stays bsk-only.
- `!browser status`: line `Moli: <version> at <path> (--lite)` (`(first; switch to chrome when
  needed)` under headless_first + `auto`, then `Transport: moli`) or `Moli: not installed (--lite
  falls back to the normal order)`; `Fix: install Moli` when `transport = "moli"` or headless_first
  + `auto`; `Fix: update Moli`
  when the found build is not the pin.
- Tests: `tools_browser::{headless_engines_are_opt_in_and_lite_means_moli,
  moli_serves_with_layout_on_its_own_port, moli_is_told_from_chrome_by_its_version_key,
  a_lite_turn_without_moli_falls_back_to_cdp_and_says_why, the_text_wait_reads_text_content_too,
  headless_first_starts_on_moli_and_switch_moves_to_chrome,
  headless_first_without_moli_falls_back_and_lite_refuses_chrome}`,
  `browser_status.rs::headless_first_reports_moli_first_and_asks_for_it`,
  `common/tests/browser_status.rs::moli_reports_its_build_and_the_install_only_when_configured`,
  `bot/tests/bsk_setup.rs::a_moli_pin_installs_moli_exe_and_its_card_says_moli`,
  `commands.rs::browser_install_moli_posts_the_moli_card`. Smokes S11.166, S11.167
  (`tests/smoke_browser_moli.rs`; S11.167 = real DeepSeek switches at a sign-in wall).
- Unverified: logins (no cookies), anti-bot pages, a real Discord `!browser --lite` message and ✅ click.

## Lightpanda (opt-in transport, 2026-11-01)
- Lightpanda (AGPL-3.0, headless, no rendering, CDP server) as a fourth `[browser] transport`
  value: `auto | bsk | cdp | lightpanda`. NOT primary and never part of `auto` (no Windows binary,
  and the owner's real Chrome logins are what the other transports are for). Spike + measurements:
  [spikes](spikes.md#lightpanda-over-cdp-2026-11-01-owner-request).
- Pick it: `[browser] transport = "lightpanda"` for every browser turn. `!browser --lite <task>`
  picked it until 2026-11-14 and now picks [Moli](#moli-headless-first---lite-2026-11-14) (the
  bot adds the lite note after the prompt prefix and `SAENGHARNESS_BROWSER_LITE=1` to that turn;
  `split_lite`, `harness_turn::browser_lite`). `--lite` alone = usage reply.
- Start: the tool launches `serve` itself on the first action through `common::process`
  (`Program::Lightpanda`, check-runtime clean) and kills it when the turn's tool state drops; a
  Lightpanda already answering `/json/version` on the port is reused and left running. Keys:
  `lightpanda_command` (default `wsl.exe -d Ubuntu-24.04 --cd ~ -e .local/bin/lightpanda`, shell-style
  words, `serve --host 127.0.0.1 --port <n>` appended) and `lightpanda_port` (default 9339, never
  9222: that is Chrome's). Turn env `SAENGHARNESS_BROWSER_LIGHTPANDA`, `..._LIGHTPANDA_PORT`,
  `SAENGHARNESS_BROWSER_LITE`. Telemetry off: `LIGHTPANDA_DISABLE_TELEMETRY=true` (forwarded with `WSLENV`).
- It speaks plain CDP, so `State::cdp` connects to its websocket and every CDP action runs the
  existing code; the reply line says `via lightpanda`.
- Refused with a reason (`lightpanda_gate`, spike-proved broken): `download` (the file lands as `<guid>`
  but no download events arrive, so no name and no completion) and `click_at` (synthetic layout). Everything else is allowed; a screenshot is real but
  not pixel-faithful to Chrome.
- Failure to start (no WSL, binary missing, port taken by a non-Lightpanda, no answer in 20 s)
  falls back to the normal order for `transport` (`lightpanda` -> `auto`: bsk -> cdp -> launched
  Chrome); the first reply (or its error) carries `lightpanda unavailable (<why>); using the
  normal order`, once. A refused `download` is NOT a fallback: the turn stays on Lightpanda.
- `!browser status` / `browser_setup status` list `Transport: lightpanda` when so configured; it
  does not probe WSL (a failed start is reported at use).
- Install (manual, WSL itself is the owner's): in the distro
  `mkdir -p ~/.local/bin && curl -fsSL -o ~/.local/bin/lightpanda
  https://github.com/lightpanda-io/browser/releases/download/nightly/lightpanda-x86_64-linux &&
  chmod +x ~/.local/bin/lightpanda`, check with `wsl.exe -d Ubuntu-24.04 --cd ~ -e
  .local/bin/lightpanda version`. No `!browser install lightpanda` card: the nightly asset has no
  pinned hash, so the pinned-sha256 install flow ([Install](#install-browser-install--browser_setup-install-owner-gate-c-2026-10-30)) does not fit.
- Tests: `tools_browser::lightpanda_is_opt_in_only`, `lightpanda_refuses_download_and_click_at_only`,
  `lightpanda_command_splits_and_gets_the_serve_flags`, `lightpanda_port_reads_the_env_and_defaults`,
  `lightpanda_running_tells_it_from_chrome_and_silence`, `a_lightpanda_that_cannot_start_falls_back_to_cdp`;
  bot `commands::browser_lite_adds_the_lite_note`, `harness_turn::lite_marks_only_a_browser_command_turn`.
  Smokes S11.102 / S11.103 (`tests/smoke_browser_lightpanda.rs`, real Lightpanda in WSL; real
  fallback to a launched headless Chrome).
- Unverified: a login, JS-heavy pages, `!browser --lite` through a real Discord message.

## Comparison with the Antigravity IDE `/browser` (2026-10-28)
Source: the IDE's Go language server, `resources/app/extensions/antigravity/bin/
language_server_windows_x64.exe` (IDE 2.5.5), strings + tool names.
- The IDE drives **its own** Jetski Browser (Playwright/CDP it launches; experiment flags
  `local_chrome_user_data_dir`, `use_ls_chrome_devtools_mcp`), sends a `page_id` with every call,
  addresses elements by **index into a DOM "selector map"** (`browser_get_dom`,
  "element with index %d does not exist in selector map"), clicks with real mouse events at the
  element or at pixel coordinates (`browser_drag_pixel_to_pixel`, `mouse_down`/`mouse_up`/
  `mouse_wheel`), checks visibility first, runs JS in an isolated world, records every
  interaction as WebM, and exposes console/network/performance/lighthouse tools.
- Ours keeps the owner's **real Chrome** (their logins) and the a11y `uid` model. The gaps that
  comparison exposed (JS-only click, appending type, no dialog handling, hidden current tab) are
  fixed above. Deliberately not implemented: WebM recording, performance traces, lighthouse, memory
  snapshots, `BROWSER_SUBAGENT_MODE_*` (main-agent-with-browser-tools mode). Prompt rules added
  2026-11-15: [Browser agent prompt](#browser-agent-prompt-owner-gate-b-2026-11-15).

## Findings
- 2026-10-27, Chrome with remote debugging enabled from `chrome://inspect/#remote-debugging`
  (port 9222): `GET /json/version` -> 404 (no HTTP discovery endpoints in this mode; use the
  file's path, never `/json`). A websocket open to `ws://127.0.0.1:9222/devtools/browser/<id>`
  (Python `websockets` 13.1, 60 s open timeout) got no handshake reply -> `TimeoutError`.
  Cause suspected, not confirmed: Chrome holds the upgrade until the user clicks "Allow" on its
  remote-debugging permission dialog. Lesson: the client needs a long handshake timeout and an
  error telling the owner to look for the Chrome dialog.
- 2026-10-27, headless Chrome with `--remote-debugging-port=0` on a throwaway
  `--user-data-dir`: no permission dialog, `DevToolsActivePort` written at once, full tool flow
  works (`tests/smoke_browser.rs`, 2.8 s). The 60 s handshake timeout stands for the
  interactive flow.
- 2026-10-28 confirmed, `Runtime.evaluate` that opens an `alert()` never replies while the dialog
  is up (live smoke: `Runtime.evaluate: no reply after 30s`). Fix: answer the dialog from
  `Cdp::call`'s read loop, not only between actions.
- 2026-10-28 confirmed, element centre clicks work on a served page: `click` reported
  `Clicked uid=5 at (333, 90)` and the page's handler ran (`wait_for text "clicked"` passed);
  `type` replaced `old` with `new value`; `select_option` moved the select to `Two`.

## Known failures
- Browser sub-agent had no `browser` tool (owner bug 2026-11-01, thread `TH03`, job
  `0ab5574b`): `!browser` and a plain "use the browser agent" both ran `agent {agent: "browser"}`; the
  child (`agents/agent-2/agent.json` `agent: browser`) answered "no browser tool, only WebFetch". Root
  cause (confirmed: red test listed `read_url` but no `browser`): `tools::all` passed agent id `""`
  whenever `SAENGHARNESS_AGENT_DEPTH` was set, and every sub-agent has it, so the gate never matched; the
  smokes `env_remove` that var and missed it. Fix: `all` passes `agents::parent_id()` (the run's
  `--agent`) always; nesting still drops `agent`/`send_message`. Test
  `root_cli::a_nested_browser_sub_agent_offers_the_browser_tool` (real exe, depth 1), smoke S11.94. Lesson: a smoke
  that strips the env a real spawn sets does not test the real spawn.
- No download action (same thread; fixed 2026-11-01): a click saved into Chrome's own download
  folder, so "save into `C:\_Games`" could not be honored. Fix: action `download {uid, dir}`
  ([above](#design-owner-gate-a-2026-10-27)). Still open: the generic terminal rule "treat anything
  outside the project as read-only" can make a model refuse the folder on its own; the tool itself
  writes there. Same thread, not bot bugs: Google Drive `Quota exceeded` (HTML instead of the RAR)
  and MediaFire Cloudflare `Just a moment...` blocked `curl`.
- Browser sub-agent refused every site (owner 2026-11-05, thread `TH08`, `agents/agent-1`):
  `browser` -> `'bazaardb.gg' is not in the browser allowlist (empty)`; `browser_setup` -> `Transport: none`,
  `bsk: not found`, `CDP: no DevToolsActivePort`, `Launch: off, no Chrome found`; the child fell back to
  `read_url` (no XHR / `__NEXT_DATA__`). Root cause (confirmed): config, not code - `[browser]
  allowed_domains = ""` (deny all) + `launch = false`, and no `chrome.exe` on the machine (only
  Edge). Fix: owner-approved `allowed_domains = "bazaardb.gg"`, `launch = true` in the root and
  installed `config.toml`; Chrome installed (`winget install -e --id Google.Chrome`, lands in
  `%ProgramFiles%\Google\Chrome\Application`). Verified: `smoke_browser::the_tool_starts_its_own_chrome_when_no_port_answers`
  + `the_browser_agent_drives_real_chrome_over_cdp` pass (4.7 s). Takes effect for new turns after
  a reinstall/restart. Lesson: run `!browser status` first; a new site needs its domain added.
  Follow-up (owner gate B, same day): `allowed_domains = "*"` allows every host and is now the
  default; first live run opened bazaardb.gg but met Cloudflare `Just a moment...` in headless Chrome.
