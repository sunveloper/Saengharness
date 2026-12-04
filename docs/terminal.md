# terminal + explorer

`bot::terminal` (`!terminal`), `bot::explorer` (`!ls` / `!explorer`), `common::process::pty` (ConPTY shell, spike S7 in
[spikes](spikes.md)). Settings: [config](config.md#terminal-settings-botterminalsettingsfrom_settings).

## Wiring
- `lifecycle::assemble_with` builds one `Terminal` (`real_spawner()`) and one `Explorer`, hands
  both to `Dispatcher::with_terminal/with_explorer` and `Router::with_terminal/with_explorer`.
- Dispatch: `Terminal::handle` runs first on every message (before `parse`): `!terminal ...`
  anywhere, and any message in a thread with a live session, is the terminal's. `!ls` /
  `!explorer` in a session thread fall through to the chain. Chain: `!ls` / `!explorer`
  (`Rule::Args`) go to `Explorer::command`.
- Router: custom ids `saengharness:terminal:<action>` / `saengharness:explorer:<action>`; the router's
  owner guard acks a stranger's click. Not wired (None): `router: click acked only`
  `reason="no terminal"|"no explorer"`.
- Thread deleted / archived / locked: `Bot::close_gates` closes its session (`thread ถูกลบ` /
  `thread ถูก archive/lock`).

## Terminal
- `!terminal [path]`: needs `DISCORD_OWNER_ID`; path = arg, else `TERMINAL_DEFAULT_CWD`, else
  `C:\`; missing folder replies `❌ ไม่พบโฟลเดอร์`. Outside a thread it creates a thread from the
  command message (`thread_title(cwd)`); max `TERMINAL_MAX_SESSIONS` sessions.
- Subcommands: `kill|exit|stop|off|close`, `help|?`, key names (`ctrl-c` ...), `raw <text>`,
  `status`. In the session thread: plain text = typed + Enter (paste chunks of
  `TERMINAL_PASTE_CHUNK_CHARS`, `TERMINAL_PASTE_CHUNK_DELAY_S` apart, code fences stripped);
  `!ctrl-c !up !down !left !right !enter` = key, message deleted; `!kill` closes.
- Card: one persistent V2 pager (`DeleteButton::Never`): header `🖥️ shell @ cwd`, the vt100
  screen + 400-line scrollback packed to 1990 chars, buttons ⬆️ older / ⬇️ newer / ⏬ live / ✖.
  Repaint every `TERMINAL_UPDATE_INTERVAL_S` through the edit queue only when the text changed.
- ✖ / `!kill` / shell exit / write failure: final red card, buttons disabled, shell torn down
  off-thread (`Pty::close`, bounded 5 s). No idle auto-kill: a session lives until one of those.
- Thai: `HostWidth` maps combining marks to the ConPTY's one-column width and `unmap` restores
  them; the card shows the text exactly (S8.4).
- Shell: `TERMINAL_SHELL`, else `Program::TerminalShell` (pwsh, else powershell); env
  `POWERSHELL_UPDATECHECK=Off`; DSR (`ESC[6n`) answered from the vt100 cursor.
- Tests swap the `Spawner` (`Terminal::set_spawner`); `real_spawner()` is the ConPTY one.

## Explorer
- `!ls [path]` / `!explorer [path]`: needs `DISCORD_OWNER_ID`. Body = `Explorer::open_card(channel, raw)`, also called by the dashboard 🖥️ `My Computer` button with `Explorer::resume_path()` ([dashboard](dashboard.md)). No path = drive list (Windows: A-Z exists
  probe; Linux/macOS: `explorer::mount_roots` over `/proc/self/mounts`: `/`, then `/home`, then `/dev/*` mounts under `/run/media`, `/media`, `/mnt` (loop devices, system subvolumes, pseudo filesystems and duplicates skipped; `\040`-style escapes decoded); no `/proc` = `/` only; each entry is an absolute path). Card: path, `หน้า n/m`, `ทั้งหมด N รายการ`, 10 entries per page as buttons, ⬆ ขึ้น /
  📋 Copy Path / ◀ / ▶ / 📁 files toggle / 🚀 open / ✖.
- State: SQLite `cards` row, kind `explorer` (path, page, files shown, selected file); a click
  on a card with no row = `explorer: click acked only reason="unknown card"`.
- Last path: bot.db `kanban_state` key `fs_last_path`, shared
  with the kanban folder picker ([kanban](kanban.md)). Written on every card sent and every
  re-render (`""` for the drive list). `resume_path()`: saved folder gone or a
  drive root = clear, `""`; else save and return its parent, so each 🖥️ press climbs one level.
  `!ls` with no path stays the drive list.
- Actions: `next prev up files copy close open entry:<i>`. `copy` posts the path (and the
  selected file) as code blocks. `close` deletes the card and forgets the row.
- 🚀 open: refusal order no path / not a dir / stranger / already opening; then a ⏳ card, thread
  started from it (`namer`), backend ping, ⏳ card deleted; no job system = `NO_JOBS` reply.

## Log lines
- WARN `explorer: path not resolved` (error, reason `absolute path failed, raw kept`), `explorer: open render failed` / `explorer: open repaint skipped` (message_id, reason): card render error on the open-thread click.
- `cmd: terminal` `outcome=disabled|no owner|max sessions|no folder`; `cmd: terminal kill|key|raw`.
- `terminal: session opened` (channel, cwd, shell) / `terminal: session closed` (reason) /
  `terminal: shell exited`; `terminal: input` (len), `terminal: key alias`, `terminal: click`.
- WARN `terminal: writer gone; closing`, `terminal: close click ignored reason="no session"`,
  `terminal: shell lookup failed; using powershell.exe`. ERROR `terminal: thread create failed`,
  `terminal: shell spawn failed`, `terminal: card send failed; closing the shell`.
- `pty: shell started` (exe, pid, host, rows, cols) / `pty: shell closed`; WARN
  `pty: host process not found ...`, `pty: master drop hung; terminating host`,
  `pty: SetConsoleCtrlHandler failed ...` (Ctrl+C will not reach the shell).
- `explorer: card sent` (path, page), `explorer: click` (action, message_id, path),
  `explorer: thread opened`; WARN `explorer: refused`, `explorer: open refused`,
  `explorer: click acked only`, `explorer: list failed`, `explorer: card delete failed`.
- Read: `saengharness diag log` and grep `terminal:` / `explorer:` / `pty:`.

## Tests
- `crates/bot/tests/terminal.rs` (17), `crates/bot/tests/explorer.rs` (12), `dispatch.rs`
  (`!explorer` parse), router/lifecycle wiring.
- Smokes: `tests/smoke_terminal.rs` S8.4 (real ConPTY `ping -t` + Ctrl+C stop ≤ 1 s, then a real
  session in the test channel, Thai echo read back), `tests/smoke_explorer.rs` S8.5 (card in the
  test channel, click handler driven with synthetic acked interactions). Unverified: a real
  client click.

## Not implemented
- Dashboard 💻 button and `change_repo`, attachment paste,
  ⏳ settle reactions; terminal `!continue` and the ads-filter command are plain shell input
  (the ads-filter settings are dropped, no reply).
- Idle restart reads only `Terminal::count()`.
