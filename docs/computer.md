# Computer use (🖥️ `computer_use`, base tool of every Anvil thread)

Owner 2026-11-10 (gate C: hermes-clone on a vendored cua-driver; same day: base tool, no
`!tool on` bundle, no consent card — a model call runs at once). Based on hermes-agent
`tools/computer_use/` (`https://github.com/nousresearch/hermes-agent` @ `396fe52b`), a thin
wrapper over `cua-driver` (`https://github.com/trycua/cua`, Rust, stdio MCP). Source:
`crates/bot/src/computer.rs` (config, turn env, specs, `Computer` with the sticky target,
rendering), adapter `computer_tools` + `McpHostTool` in `src/harness_builtins.rs` (shared with
roblox), gateway `craft::Gateway` ([craft](craft.md#gateway-craftgateway)), vendoring
[craft § vendored](craft.md). Not taken from hermes: per-action approval, aux vision model,
spill files. Owner 2026-11-15 (gate A): 7 ideas from `vercel-labs/agent-desktop` @ `8ffecc1` on
the same driver ([below](#agent-desktop-ideas-owner-2026-11-15-gate-a)).

## Config (`[computer]`, `config.example.toml`)
- `command` (`COMPUTER_COMMAND`, `keys::COMPUTER_COMMAND`) default `"cua-driver mcp"`: shell-quoted
  (`shlex`). The build vendors the newest `cua-driver-rs-v*` release's
  `cua-driver-rs-<ver>-windows-x86_64-binary.zip` (sha256 from the asset `digest`; 0.73.7 on
  2026-12-09; fallback cache, else pin `PINNED_CUA` 0.21.0 `d63f6a78…` in `vendored_build.rs`;
  [craft](craft.md#vendored-tools)); the first boot extracts it to
  `<data>\vendor\cua-driver\` (`cua-driver.exe` + `cua-driver-uia.exe` + `cua_driver_sdk.dll`)
  and rewrites the key to `"<exe> mcp"` (runtime pick, `picks.rs`). `""` = no tool (WARN
  `computer: no command; no tool this turn`); unbalanced quote = ERROR `computer: command not parsed`.
- Read per turn (`harness_turn`): an edit applies from the next turn.

## Flow
- `harness_turn` → `computer::turn_env` on every Anvil turn: `SAENGHARNESS_COMPUTER_ARGV` (JSON argv)
  + `SAENGHARNESS_COMPUTER_CATALOG` (`<session>/computer_catalog.json`). No `SAENGHARNESS_UNLOCKED_TOOLS`
  entry involved.
- Bin: `computer_tools` → `computer::from_env` → one `Computer` (gateway started lazily on the
  first call, `ENV_ALLOW` env + `CUA_DRIVER_RS_TELEMETRY_ENABLED=0`). Main agent only
  (`agents::nested()` = none).
- Driver calls are blocking stdio round trips (`craft::TIMEOUT`) on a scoped thread.

## Tools the main agent gets (`computer::specs`, 4)
- `computer_use {action, ...}` (`use_schema`, ~3 KB): `capture` (mode `som` default = picture +
  numbered elements | `vision` = picture | `ax` = elements; `app="screen"` = `get_desktop_state`,
  else `get_window_state`; `text=` = `query`), `click|double_click|right_click|middle_click`
  (`element` from the last capture or `coordinate [x,y]`, `modifiers`), `drag`, `scroll`
  (`direction`, `amount` ≤ 50), `type` (`type_text`), `key` (`press_key` / `hotkey`; `key_combo`
  maps cmd→win, return→enter, esc→escape), `set_value`, `zoom` (`region [x,y,w,h]` -> the
  driver's corners `x1,y1,x2,y2`), `wait` (≤ 30 s; with
  `text=` = `verify_state`, ≤ 10 s), `list_apps`, `list_windows`, `focus_app` (`bring_to_front`,
  the one foreground step), `launch_app`. `capture_after=true` appends a capture to any action.
- Sticky target (`Sticky {pid, window_id, snapshot_id, title}`): set by a capture, by
  `launch_app` (the new window) or by the first action (`app` substring of app name/title,
  case-insensitive; else the frontmost window). `list_windows` = `windows_of`: drops
  shell/overlay windows (`is_app_window`) and hidden ones (`hidden_window`), front to back (highest
  `z_index` first, `null` last), marks `(minimized)`.
- Capture text: head, `elements=N` (or `N of M` with `text=`), cua's warnings
  (`capture_notes`), `[i] Role "label"` lines, cap `MAX_ELEMENTS` 100 then
  `... N more elements; capture text=<word> lists only the matching ones`; a PNG whose base64 >
  `MAX_IMAGE_BASE64` (1 MiB) is re-encoded as JPEG (`shrink_images`).
- Gateway over the raw driver (57 tools, `tools/list` 158 KB — why only the compact tool is
  shown in full): `computer__find {query, limit}`, `computer__schema {name}`,
  `computer__call {name, args}`; same ranking and catalog cache as craft.
- Refusals are `is_error` text from the bot (`unknown action …`, `launch_app needs app=…`,
  `no on-screen window matches app=…`); driver/server failures are `computer: <cause>` and the
  next call restarts the server (ERROR `computer: call failed`). A failed input call adds
  `; the <action> may have taken effect anyway: capture (or list_windows) before repeating it`
  (`Computer::act`, ERROR `computer: action outcome unknown`).

## agent-desktop ideas (owner 2026-11-15, gate A)
Studied `vercel-labs/agent-desktop` @ `8ffecc1` (Rust, ~379k lines; clone in gitignored
`spikes/agent-desktop`). Kept on cua-driver: agent-desktop's coordinate clicks need `--headed`
(real cursor, focus steal); cua's run in the background. Implemented, all in `crates/bot/src/computer.rs`:
- CU1 frontmost = highest `z_index` (cua's `list_windows` doc: "higher values are closer to the
  front; null means stacking order is unavailable"). Bug fixed: the wrapper sorted ascending, so a
  capture/type without `app` hit the BACKMOST window (measured: Discord z=10 in front, wrapper
  picked `TextInputHost.exe` z=1); the old unit test asserted the inverted order.
- CU2 `hidden_window(window_id)`: DWM `DWMWA_CLOAKED` != 0 or `WS_EX_TOOLWINDOW` (agent-desktop
  `window_ops::passes_filter`; `windows-sys` feature `Win32_Graphics_Dwm`). Measured: cua's
  `on_screen_only` list holds `TextInputHost.exe` cloaked=2 at 1920x1080 and Program Manager
  (tool). An unreadable handle counts as visible. Off Windows: nothing hidden. Tests swap
  `Computer::hidden`.
- CU3 `capture_notes(structuredContent)`: `degraded: <degraded_reason>`, `escalation:
  <recommended>: <reason>` (`px` = click by coordinate off the picture), `coverage: <key>
  <status>, ...; capture app=screen shows what a window capture misses` (Chromium:
  `browser_chrome not_observable_in_window_scope`). Before: the model saw only `elements=0`.
- CU4 `capture text=<word>` -> `get_window_state query=` (case-insensitive, label or value):
  matches + their ancestors, original indices kept, a full new snapshot (a click by any index of
  the window works after it; measured). Header `elements=N of M (text=...)`.
- CU5 `launch(name)`: cua launches with `SW_SHOWNOACTIVATE`, so the frontmost window stays the
  owner's; the new pid's window becomes the target: from the reply's `windows[]`, else
  `list_windows pid=` every 250 ms up to `launch_wait` (`LAUNCH_WAIT` 10 s). No window (console
  tool, launcher handoff; cua still says `running: true`, measured with `whoami.exe`): reply
  `no window for pid N after 10.0s; the target stays ...`, target unchanged. INFO
  `computer: launch target set` / WARN `computer: launch found no window`.
- CU6 `wait text=<word> [seconds]` -> `verify_state {expect: [{element: {selector:
  {label_contains}, exists: true}}], timeout_ms}` (default and max `MAX_VERIFY_SECS` 10: the
  driver refuses `timeout_ms` > 10000). Labels only, case-insensitive. `seen text=... after Xs:
  Role "label"` or `not seen ... (verify_state unknown: observation_unavailable); not proof it is
  absent` (the driver cannot prove absence: `exists: false` is rejected). INFO `computer: wait
  text` (text length only, never the text).
- CU7 `Computer::act` wraps every input call (click family, drag, scroll, type, key, set_value,
  focus_app, launch_app); `zoom`, captures and `verify_state` only read, so no note
  (agent-desktop `disposition`: `delivery_uncertain` = retry unsafe).
- Ended session (2026-11-17, thread TH16): the driver ends its session after
  ~600 s idle (measured: 620 s idle -> refused, 10 s -> fine; `CUA_DRIVER_RS_SESSION_IDLE_TTL_SECS`
  had no effect) and then refuses every call with `this session has ended; call start_session
  explicitly to reuse its label`. That is an `isError` reply, not a transport failure, so the
  gateway keeps the server and every later call failed the same way. `Computer::call` (every
  driver call, `computer__call` included) sees `SESSION_ENDED`, calls `start_session` (the
  call's own `session` label, else `{}`), INFO `computer: driver session ended`, and retries
  once; a refused call never ran, so the retry repeats no input. `start_session` refused: ERROR
  `computer: start_session failed`, the original refusal goes to the model.
- Not implemented: refs re-resolved per action (cua keeps an index map per snapshot), menu/dialog
  surfaces (a detector of our own), skeleton/drill (`text=` covers it), interactive-only
  filtering (cua sends no action list: unnamed buttons would vanish), cursor overlay,
  sessions/trace, sandbox, headed input.

## Driver facts (measured 2026-11-10, `spikes/cua`, 0.21.0; 2026-11-15 additions)
- 2026-11-15: `list_windows` 0.26 s; `get_window_state query=` 0.25-0.67 s (Explorer: 4 of 504
  returned); `verify_state` found 0.47-1.95 s, not found = the whole timeout then `unknown`;
  `launch_app charmap` 1.0-1.55 s, Store Notepad 5 s, both with the window in the reply
  (`windows[].z_index` there is 0, the real one comes from `list_windows`); unknown app =
  `isError` `App "x" was not found in shell:AppsFolder or by Windows PATH/association lookup`.
- `click` by index needs the snapshot: `bare element_index is not accepted`; an older snapshot =
  `element_token is stale; call get_window_state again`.
- Capturing cua's own overlay window: `Permission denied: Cua Driver refuses operations that
  target its own authorization process` (the `is_app_window` filter keeps it out).
- init 0.07 s; `list_windows` 0.35 s; `get_window_state {pid, window_id}` 0.4 s = `elements[]`
  (`element_index, role, label, frame`) + `tree_markdown` + one `image/png` (~760 KB b64 for
  1456x782); `get_desktop_state` = full-screen PNG.
- Input goes in the background: no focus steal, works on hidden/minimized windows.
- Gotcha (confirmed): the driver's `screenshot` tool answers `Permission denied: no reviewed
  risk classification` — use `get_window_state` / `get_desktop_state` (hermes does the same).
- Telemetry is on by default; the child env sets `CUA_DRIVER_RS_TELEMETRY_ENABLED=0`.
- Arg shapes (`click {pid, window_id, element_index|x,y, snapshot_id, button, modifier}`,
  `hotkey {keys:[..]}`, `zoom {x1,y1,x2,y2}`) come from the spike's `tools/list`; the smoke
  verifies them against the real driver. Gotcha (confirmed 2026-11-17): `zoom` was sent as
  `{x,y,width,height}` until S11.185 — the driver answered `Missing required region coordinates
  (x1, y1, x2, y2).`; the stub had accepted any shape.

## Tests
- `crates/bot/tests/computer.rs` (stub `Server`): argv/env, specs, key combos, list_windows
  filter + front-to-back order + hidden windows, the real `hidden_window` on the shell window,
  sticky target + click args, refusals, capture modes, degraded/coverage notes, `capture text=`,
  `launch_app` target (reply window, polled window, none), `wait text=`, input lost in transport,
  element cap + JPEG shrink, gateway three, dead server.
- `backends::harness_turn_carries_the_computer_driver_without_any_unlock`,
  `harness_builtins::computer_tools_offer_the_four_when_set_and_skip_sub_agents`.
- Smoke S11.151 `tests/smoke_tool_computer.rs` (real driver; [smoke-checks](smoke-checks.md));
  S11.174 same file (order, hidden, notes, `launch_app` Character Map, `text=`, `wait text=`).
