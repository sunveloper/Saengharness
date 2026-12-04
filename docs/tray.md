# Tray, startup task, global rules sync
- Where: `crates/bot/src/tray.rs` (menu, `TrayTarget`, `on_action`, `attach`, `host`, `post_menu_command`); `crates/bot/src/startup_task.rs` (`ensure`, `ensure_startup`, `run_program`); `impl TrayTarget for Bot` + `LiveRestart::kill_children` in `crates/bot/src/lifecycle.rs`; `src/main.rs` (bare `saengharness` runs inside `tray::host`; hidden `tray-host --child <cmd>`). Icon `assets/Lara2.ico` (`include_bytes!`; frames 16/24/32/48/64/128/256; `icon()` picks the `SM_CXICON` frame (32 at 96 DPI) via `LookupIconIdFromDirectoryEx` and Explorer scales it to the tray). Gotcha (confirmed 2026-10-24): a single 256 frame looked blocky in the tray, `CreateIconFromResourceEx` downscales it to 16 badly; test `tray::the_tray_icon_carries_the_frames_pillow_writes` guards the frames. Copying the file in keeps its old mtime, so cargo does not rebuild: `cargo xtask install` checks the bytes ([dev-scripts](dev-scripts.md#install)). Global rules sync: `crates/bot/src/session/rules.rs` ([session](session.md); tests `crates/bot/tests/session_rules.rs`).
- Win32 via raw `windows-sys` (`Shell_NotifyIconW`, hidden window class `SaengharnessTray`), not tray-icon + muda ([architecture](architecture.md) Lifecycle names those): no new crate, ~300 lines.

## Threads
- `main` (bare `saengharness`): `boot`, then `tray::host(closure)`. `host` creates the hidden window on the main thread, runs the closure (tokio runtime + `lifecycle::run_with`) on thread `bot`, pumps `GetMessageW` until quit.
- `run_with` calls `tray::attach(Weak<Bot>)` right after `hold_lock`: icon shows only once this instance owns the lock (a declined lock never shows an icon).
- Quit: Exit (at once) or the bot thread returning (restart handed over, boot error) posts `WM_APP+3`. After the loop: icon removed, window destroyed, `host` waits `EXIT_GRACE` 5 s for the closure; `None` = still running, `main` returns, process ends.
- No window (off Windows, `RegisterClassExW`/`CreateWindowExW` failed): closure runs on the main thread, warn `tray: host skipped`.

## Menu (`ITEMS`)
- `1` "Saengharness <version> (Running)" (grayed), `2` "Restart", `3` "Exit"; left or right click opens it. `menu_action(id)` maps 2/3, else `None`.
- Exit = `Bot::tray_exit`: `children.kill_all_active()` (every registered backend tree, `kill_process_tree`), lock released (`saengharness.lock` removed), `shutdown` notified; tray quits.
- Restart = `restart_now(false, None, "tray")` (start purge runs in the successor); `LiveRestart::kill_children` now kills the child registry too. Failure: warn `tray: restart`, tray stays.
- Not attached yet (boot before the lock): Exit quits anyway (warn `tray: exit early`), Restart warn `tray: restart skipped`.
- Explorer restart (`TaskbarCreated`): icon re-added.

## Version
- `bot::VERSION` = `vYYYY.MM.DD.HHMMSS` (owner 2026-11-09): tray tooltip `Saengharness <version>`, menu row 1, `saengharness --version`, `boot: start version=..`.
- Set at build time, no tracked file and no hook: `crates/bot/build.rs` `version()` runs git, `bot::build_version::derive` picks the first that parses: current branch `YYYY-MM-DD-HHMMSS` (task branch), else HEAD subject `Merge branch '<name>'` (main after `cargo xtask merge`), else HEAD committer time (local), else `v0.0.0` (no git). Emitted as rustc env `SAENGHARNESS_BUILD_VERSION`; reruns when `.git` `HEAD` / `logs/HEAD` change.
- Why not a hook-written file: every commit would rewrite one tracked file, so every merge of two task branches conflicts on it.
- Tests: `build_version::tests` (lib), `tray::the_menu_is_title_restart_exit`; smoke S8.22.

## Startup task (`startup_task`)
- Gate `SAENGHARNESS_AUTOSTART` (`[saengharness] autostart`), default on since 2026-10-26 (owner); empty or falsy = off. Off or not Windows: info `startup task: skipped`.
- On: `run_with` runs `ensure_startup` (spawn_blocking) before the lock: `schtasks /create /tn Saengharness /tr "\"<exe>\"" /sc onlogon /rl highest /f` (5 s), then PowerShell `Set-ScheduledTask` clearing `DisallowStartIfOnBatteries` and `StopIfGoingOnBatteries` (30 s) — after every create, since `/create /f` resets both to battery-blocked. Each call windowless in a Job Object, tree killed on timeout.
- Owner only, never agents/tests. Command path: `install.cmd` wizard ([install](dev-scripts.md#install)) does all of it; by hand: set `autostart = "true"` under `[saengharness]` in `config.toml`, start the release `saengharness.exe` once (elevated: `/rl highest`); check `schtasks /query /tn Saengharness /v /fo list` (Power Management lines: no "No Start On Batteries"). Remove: `schtasks /delete /tn Saengharness /f`.

## Global rules sync
- `SAENGHARNESS_GLOBAL_RULES_SYNC` gates it (S9.8). On: `Rules::sync_global_rules` writes the payload (`<!-- PAYLOAD` marker) to `~/.claude/CLAUDE.md` (or `<config_dir>/CLAUDE.md`) + patches `settings.json`, and `~/.gemini/GEMINI.md`; foreign file backed up once to `.bak`; unchanged = no write.

## Log lines (`saengharness diag feature tray` / `startup task` / `rules`)
- `tray: host started`, `tray: attached` (`hosted`), `tray: icon shown`; warn `tray: icon not shown`, `tray: icon fallback` (Lara2.ico unreadable, stock icon).
- `tray: menu` (`action`), `tray: exit` (`children`), `tray: bot returned`, `tray: exit; process ends`; warn `tray: exit grace over`, `tray: restart`, `tray: restart skipped`, `tray: exit early`.
- `startup task: created` / `skipped`; warn `startup task: create failed`, `startup task: battery step failed` (`reason` = exit code + output).
- `rules: global sync written` / `unchanged` / `skipped`; warn `rules: global file backed up`, `rules: global sync failed`.

## Tests
- `crates/bot/tests/tray.rs` (4): menu rows, Exit quits / Restart waits, `tray_exit` kills children + releases lock + stops, `tray_restart` kills children then hands over.
- `crates/bot/tests/startup_task.rs` (4): create then battery step, no battery step on create failure, battery failure only warns, autostart default off.
- Smokes: S8.7 `tests/smoke_tray.rs` (`saengharness tray-host --child "ping -n 60 127.0.0.1"`, Exit posted with `post_menu_command`, host + cmd + ping gone); S9.15 same file `a_hard_killed_host_takes_its_child_tree` (`TerminateProcess` on the host; the [bot job](process.md#bot-job) takes the tree); S8.13 `tests/smoke_global_rules.rs` (temp home, marker, second pass unchanged).
- Why `tray-host`, not the full bot, in S8.7: the bot purges and posts to Discord, takes the instance lock and the gateway on the shared token, and a real claude/agy child spends quota. Same `tray::host` window, loop and `WM_COMMAND` handler; only the `TrayTarget` differs (a `ChildRegistry`; `tray_host` joins the bot job as the bot does).

## Gotchas
- `JobObject` is not `Send`: keep it on the thread that made it.
- A real click is unverified; the smoke posts the same `WM_COMMAND` the menu posts.

## Incident 2026-10-27: test exe registered as the logon task
- Symptom: schtask "Saengharness" (registered 2026-10-27T11:58:41) runs `target\debug\deps\all-<hash>.exe` after `cargo xtask test --all` on main.
- Root cause (confirmed): default flipped on (5990498); `lifecycle::run_with` calls `ensure_startup` before the token check, so `bot` test `boot_without_a_token_never_builds_the_wiring` (and real-exe boots in `tests/boot.rs`, `smoke_config_writer`, `smoke_config_local`, `smoke_profiles`) registered `current_exe()`.
- Fix: those tests set `SAENGHARNESS_AUTOSTART` = `"false"`; `smoke_config_bootstrap` already set `""`. Repairing the task itself is owner only.
- Lesson: any test that boots `run_with` or the real exe must turn autostart off; check with `schtasks /query /tn Saengharness /xml` (`<Date>`, `<Command>`) after a run.
