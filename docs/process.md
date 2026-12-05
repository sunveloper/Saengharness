# Process

- Where: `crates/common/src/process.rs` + `crates/common/src/process/{spawn,program,job,registry,kill,snapshot,lock,console}.rs`.
- `common::process` re-exports: `Program`, `Builtin`, `ProgramInputs`, `ConsoleMode`, `SpawnSpec`, `std_command`, `tokio_command`, `plain_command`, `JobObject`, `join_bot_job`, `release_bot_job`, `ChildRegistry`, `KillConfig`, `kill_process_tree`, `kill_process_tree_cfg`, `ProcEntry`, `process_snapshot`, `tree_pids`, `surviving_pids`, `InstanceLock`, `ConsoleAction`, `GateState`, `console_action`, `ensure_hidden_console`, `start_console_minimizer`; defines `ProcessError`.
- Also public: `program::Resolved`, `kill::{KillOps, kill_process_tree_with}`, `lock::{LockFile, LiveProc, parse_lock, lock_held_by_other, live_proc, confirm_takeover}`.
- `ProcessError`: `NotFound(name)` = `program not found on PATH: {0}`; `Resolve{what, detail}` = `could not locate {what}: {detail}`; `Io` (transparent).
- Rule: `spawn.rs` holds the only `Command::new(`; every child spawns through `std_command` / `tokio_command`; [check-runtime](dev-scripts.md#check-runtime) fails any other site.
- Design: [Spawn and processes](architecture.md#spawn-and-processes), [Lifecycle](architecture.md#lifecycle), [Process layer](architecture.md#process-layer), [Open](architecture.md#open) 3, 23, 24, 37.

## Spawn (`spawn.rs`)
- `SpawnSpec{program, inputs, args, cwd, console, show_tool_consoles}`; `show_tool_consoles` = `SHOW_TOOL_CONSOLES`, caller-supplied, never read from env.
- `std_command(&spec) -> Result<std::process::Command, ProcessError>`: `program.resolve(inputs)`, `Command::new(exe)`, `args(prefix)`, `raw_arg(raw)` (Windows), `args(spec.args)`, `stdin(Stdio::null())`, `current_dir(cwd)`, `creation_flags`. Env untouched.
- `tokio_command` = `tokio::process::Command::from(std_command(..))` + `kill_on_drop(true)`.
- `plain_command(&program, console)` = `std_command` with default `ProgramInputs` (PATH search),
  no args, no cwd, `show_tool_consoles` off: the short helper spawns chain their own
  `.args()`/`.current_dir()`/`.env()`/`.stdout()` on it. Callers (M9.10, 2026-11-01): git in
  `git_guard`, `sloppy_guard::run_git`, `work::git`, `claude::run::git_diff_stat`;
  bsk in `bsk_setup` (daemon, wrapped in `tokio::process::Command::from`), `browser_status`,
  harness `browser` (run + session stop); Chrome in harness `launch_chrome`.
  `repo_identity::SystemGit` uses `std_command` with `git_command = <its program>`.
- `creation_flags(console, show)` (private, `spawn.rs:53`): `NoWindow` = `CREATE_NO_WINDOW` (0x08000000), `0` under show; `Inherit` = `0`, `CREATE_NEW_CONSOLE` (0x10) under show. Nothing set off Windows.
- Mode per kind ([Open](architecture.md#open) 23): `Inherit` for agent runs (`Claude` / `Agy` jobs, `SelfExe` harness subprocess, `RepoTestCommand`, `GitBash`); `NoWindow` for helpers (`Git`, `WinBuiltin`, short `claude` calls).
- Why `Inherit`: `CREATE_NO_WINDOW` covers only the direct child, so a grandchild `bash` started with `&` gets a fresh visible console; `Inherit` trees share the bot's one hidden console.
- Restart relaunch (M2): `SelfExe` with `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` (0x200) `| CREATE_BREAKAWAY_FROM_JOB` (0x01000000), never `DETACHED_PROCESS` (0x8); `SHOW_TOOL_CONSOLES`: `CREATE_NEW_CONSOLE` (0x10) for `CREATE_NO_WINDOW` (`bot::lifecycle::successor_flags`). No `ConsoleMode` yields it: call `std::os::windows::process::CommandExt::creation_flags` on the returned `Command` (last call wins).
- `TerminalShell` (`!terminal`, M8): placeholder `%WINDIR%\System32\cmd.exe`. The [S7](spikes.md#s7-conpty-terminal) ConPTY path (`portable-pty`, `pwsh.exe`) spawns outside `std_command`; its PTY host is the bot's direct child, a sibling of the shell, so `kill_process_tree(shell)` misses it: one job must hold both (S7 rule 3).

## Program resolution (`program.rs`)
- `Program::resolve(&ProgramInputs) -> Result<Resolved{exe, prefix, raw}, ProcessError>`. Variants: `Claude`, `Agy`, `Git`, `GitBash`, `SelfExe`, `RepoTestCommand(String)`, `TerminalShell`, `WinBuiltin(Builtin)`, `McpServer(String)`,
  `Bsk(PathBuf)`, `Chrome(PathBuf)` (the caller found the path: `find_bsk` / `chrome_exe`; a
  missing file = `NotFound(<path>)`). Test `bsk_and_chrome_resolve_the_found_path_and_reject_a_missing_one`.
- `Claude` / `Agy` / `Git`: `ProgramInputs{claude_command, agy_command, git_command}` (config `CLAUDE_COMMAND`, `AGY_COMMAND`, passed in by the caller; `None` = PATH). A configured existing file wins; a configured multi-component path that is missing = `NotFound(<configured>)`; else PATH search for the configured or default name; a miss = `NotFound(<default name>)`, even when another bare name was configured.
- `GitBash`: `ProgramInputs::git_bash_path` when set (must be an existing `bash.exe`/`sh.exe`/`bash`/`sh`, else `Resolve{what: "git bash"}`), else `bin\bash.exe` two levels above the resolved `git.exe` (`Git\cmd\git.exe` gives `Git\bin\bash.exe`), else `Git\bin\bash.exe` under `%ProgramFiles%` then `%ProgramFiles(x86)%`, else `Resolve{what: "git bash"}` (`git_bash_in`, testable). Harness fallback to PowerShell: [harness](harness.md#shell).
- `SelfExe` = `std::env::current_exe()` (`Resolve{what: "current exe"}`).
- `RepoTestCommand(s)`, the only shell-string path: `%WINDIR%\System32\cmd.exe /D /S /C` + raw `"<s>"` (`/S` strips exactly the outer quotes; std arg quoting would emit `\"`, which cmd does not unescape); `/bin/sh -c <s>` elsewhere. Never add `args`.
- `WinBuiltin`: `Schtasks` = `%WINDIR%\System32\schtasks.exe`, `Explorer` = `%WINDIR%\explorer.exe` (not in System32). Fixed paths, never PATH (hijack defence). `%WINDIR%` = env `SystemRoot`, else `windir`, else `C:\Windows`. Off Windows: `Resolve{what: "windows builtin"}`.
- PATH search (`which_in`, `shutil.which` order of gh-109590): a name with a separator or an absolute path counts only if it is a file; on Windows an extensionless name tries each PATHEXT entry (lowercased, in order) before the bare name, so `claude.cmd` beats an extensionless npm shim; a name with an extension, or any name off Windows, is tried as-is; unset PATHEXT = bare name only; unset PATH = not found.
- Env reads in `common::process`: only `ProgramFiles`, `SystemRoot`, `windir`, `PATH`, `PATHEXT` (all in `program.rs`).

## Job Object and child registry (`job.rs`, `registry.rs`)
- `JobObject::new()`: `CreateJobObjectW` + `SetInformationJobObject(JobObjectExtendedLimitInformation)` with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` (0x2000). Failure: warn `process: job object skipped` (reason), an inert job (every call a no-op); startup goes on.
- `assign(pid)`: `OpenProcess(PROCESS_SET_QUOTA (0x0100) | PROCESS_TERMINATE (0x0001))` + `AssignProcessToJobObject`; best-effort, warn `process: job assign skipped` (pid, reason). Processes the child creates after `assign` inherit the job.
- `kill()` = `CloseHandle`, idempotent; `Drop` calls it; the OS closes the handle when the bot crashes or is terminated, so every assigned tree dies with the bot.
- Model: one job, bot outside it, each CLI child assigned right after spawn. Since 2026-10-24 the [bot job](#bot-job) also holds the bot itself.
- `ChildRegistry` poison-tolerant `Mutex` over `active: HashSet<u32>` + `jobs: HashMap<String, u32>`; `add`, `discard`, `active_pids` (sorted), `any_active`, `set_job(job_id, pid)`, `job_pid`, `clear_job`.
- `kill_all_active` copy and clear under the lock, then `kill_process_tree` each pid in turn outside it.

## Kept processes vs the turn job
- A process a turn starts is a child of the turn job and dies at turn end, detached ones included. A process started through `keep start` is spawned by the bot with its own `JobObject` outside any turn job and lives until `keep stop`, idle TTL, thread close or bot exit (it stays in the bot job). See [keeper](keeper.md).

## Bot job
- Owner, 2026-10-24: every process the bot spawns dies with the bot, however the bot ends (crash, Task Manager, `taskkill /F`, restart).
- `join_bot_job() -> bool`: `src/main.rs` calls it right after `boot` (bot path) and in `tray_host`. New job `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK`, `AssignProcessToJobObject(GetCurrentProcess())`; handle kept in `static BOT_JOB` (never closed: the OS closes it at exit, killing every member). Every later child (backend CLIs, REA `McpClient`, ctx `capture`, git helpers, per-job `JobObject`s nested inside) inherits it. Once per process; a second call returns `true`.
- Nested, never "skip when inside a job": the installed bot already sits in an outer job that refuses breakaway (log `lifecycle: successor spawn retry error=Access is denied. (os error 5) reason=breakaway refused`), and `cargo test` runs inside cargo's job. Nested jobs need Windows 8+.
- `release_bot_job() -> Vec<u32>`: `LiveRestart::kill_children` ([lifecycle](lifecycle.md)) calls it after `kill_all_active`, before `spawn_successor`. Reads `JobObjectBasicProcessIdList` (cap 4096 pids), `TerminateProcess` every member except self, then sets LimitFlags = `BREAKAWAY_OK` only (kill-on-close cleared), so a successor born inside the job (breakaway refused) outlives the old bot. Returns the pids terminated. No bot job: empty, no-op.
- Off Windows: `join_bot_job` = `false`, `release_bot_job` = empty.
- Ceiling: a release whose successor spawn then fails leaves the bot running without kill-on-close until it next restarts.

## Tree kill (`kill.rs`, `snapshot.rs`)
- `kill_process_tree(pid) -> bool` = `kill_process_tree_cfg(pid, KillConfig::default())` (`deadline_s` 5.0, `poll_s` 0.2). `true` = confirmed gone or empty census; `false` warns `process: kill tree not confirmed` (pid, ms, still, outcome=alive); `true` logs info `process: kill tree` (outcome=gone).
- Census `process_snapshot()`: `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS)` + `Process32FirstW` / `Process32NextW`; `ProcEntry{pid, ppid, image (lowercased basename), created}`; `created` = `GetProcessTimes` creation FILETIME (100 ns ticks since 1601) through `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION (0x1000))`, 0 when denied. Failure or non-Windows = empty.
- Walk (`tree_pids`, `walk`): a ppid edge counts only when both creation times are known and child >= parent (`edge_ok`), so a reused parent pid adopts nobody; a node with time 0 ends its branch. `surviving_pids` = a pid set filtered by a census.
- `run_kill`:
1. Root 0 (Idle), 4 (System) or own pid: warn `process: kill refused` (pid, own, reason=protected), return false.
2. Census, open root. Empty census: `TerminateProcess` the root if opened, return true.
3. Members = walk from root (creation time from the root handle, else the census), pruning 0/4/own and own's subtree (a relaunched instance is a child of the old one).
4. Open each member with `PROCESS_TERMINATE | SYNCHRONIZE (0x00100000) | PROCESS_QUERY_LIMITED_INFORMATION`, held until return. Creation time differs from the census = pid reused, dropped. Open failed = `unopened`, checked by pid in later censuses.
5. Up to `PASSES` (3) against one deadline (`now + deadline_s`, set once, `kill.rs:187`). Each pass: `TerminateProcess(h, 1)` on every held handle (re-guarded via `GetProcessId` against 0/4/own); pass 0 only, `catch_spawned`: re-snapshot, walk from the held members, admit each new descendant, terminating those it opens; then poll: every handle signaled (`WaitForSingleObject(h, 0)`) and no `unopened` pid in a fresh census = return, no survivors; deadline reached = next pass; else sleep `poll_s`.
6. Return the sorted survivors (any = false).
- Timing: pass 0 polls up to `deadline_s`; passes 1-2 start past the deadline, so each terminates and checks once without sleeping. `TerminateProcess` is asynchronous: a process exiting just past the deadline counts as a survivor. Blocks the thread (`thread::sleep`) up to about `deadline_s + poll_s` plus census time.
- Test seam: trait `KillOps` (`snapshot`, `own_pid`, `open`, `created`, `alive`, `terminate`, `monotonic`, `sleep`) + `kill_process_tree_with(ops, pid, cfg)`. Non-Windows `NoopKillOps` kills nothing and returns true.

## Instance lock (`lock.rs`)
- Path: caller-supplied. Boot passes `Paths.lock` = `<data>/saengharness.lock`, after `--wait-pid` and before the token check ([lifecycle](lifecycle.md#boot-run)).
- `InstanceLock::acquire_interactive(path) -> io::Result<Option<InstanceLock>>` = `acquire(path, live_proc, confirm_takeover)`. `Ok(None)` = the owner kept the old instance: exit. `Err` = lock file unreadable (any error but NotFound, non-UTF-8 included). `pid()` getter.
- Body: `{pid}\n{image}\n{created}\n` (lowercased exe basename, creation FILETIME, 0 when unknown). `parse_lock`: trimmed non-empty lines; bad pid = 0 (free); image lowercased; bad or absent created = 0.
- Held (`lock_held_by_other`) only when the pid is not 0 or own, `live_proc(pid)` is `Some` (`OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `QueryFullProcessImageNameW` + `GetProcessTimes`), the live image equals our own exe basename (the recorded image is not compared), and the created times match or either is 0. Else stale: overwritten silently.
- Held: `confirm_takeover` = `MessageBoxW(MB_YESNO | MB_ICONWARNING)` (0x34), caption `Saengharness Bot`, text `Saengharness is already running ({label}).` + `Yes = kill that instance (and its child processes), then start this one.` + `No = keep the existing instance and exit.`; label `PID {pid} ({image})`, or `PID {pid}` with no image.
- Yes: warn `process: lock takeover, killing holder` (pid, image or `?`), `kill_process_tree(pid)` (result ignored), then write.
- Write: plain `fs::write`, not atomic, no exclusive create; failure = warn `process: lock file not written`, the lock is still returned; success = info `process: lock` (outcome=acquired). `Drop` removes the file only if it still records our pid.
- Non-Windows: `live_proc` = `None` (never held), `confirm_takeover` = true.

## Hidden console and minimizer (`console.rs`)
- Boot ([lifecycle](lifecycle.md#boot-run), after the lock and the token, before the first spawn): `ensure_hidden_console(show)`, then `start_console_minimizer(show, GateState::default)` (M3 feeds the real gate); start later and consoles orphaned by a restart's job kill go unguarded.
- Console-subsystem exe. `console_action(has_console, attached_count, show)`: no console = `AllocConsole`, then `ShowWindow(SW_HIDE)` unless show; show = leave; `GetConsoleProcessList` count 1 (ours alone) = hide; count > 1 (shared, terminal launch) or 0 (unknown) = leave visible.
- `start_console_minimizer`: first call wins (static `MINIMIZER_STARTED`). Show: info `process: console minimizer` outcome=skipped reason=SHOW_TOOL_CONSOLES (every console and the cursor overlay stay visible). Else thread `console-window-minimizer`, info `process: console minimizer` outcome=started; spawn error = warn `process: console minimizer not started` and the flag resets.
- `gate: Fn() -> GateState{active, jobs, terminals}`, polled each pass: `active` = a backend job or terminal shell is live; the counts feed the heartbeat only. M3: the bot builds it from `ChildRegistry` and the terminal sessions; until then boot passes `GateState::default` (inactive).
- Pass every `MINIMIZER_INTERVAL_S` (0.15 s) inside `catch_unwind` (warn `process: console minimizer pass failed`). Always: `Cua.AgentCursorOverlay` windows get `SW_HIDE` + `DwmSetWindowAttribute(DWMWA_CLOAK = 13)`, logged once `process: console cursor overlay hidden` (hwnd). Scan when `active`, during `STARTUP_GRACE_S` (60 s), or every `IDLE_SCAN_INTERVAL_S` (2 s) when idle.
- Heartbeat every `HEARTBEAT_S` (10 s): `process: console minimizer heartbeat` (gate active|idle, jobs, terminals, grace): INFO only when (gate, jobs, terminals) changed since the last beat, else DEBUG (not in the file). The log-once set is cleared past `REPORTED_CAP` (5000).
- Scan: census + `tree_pids(own)`; `EnumWindows` over visible windows whose class is in `CONSOLE_WINDOW_CLASSES` (`ConsoleWindowClass`, `CASCADIA_HOSTING_WINDOW_CLASS`, `VirtualConsoleClass`). Skip owner 0, own pid, own direct children. Hide when the owner is in own tree (its extra `MINIMIZER_TARGET_IMAGES` test — `cc1.exe`, `python.exe`, `conhost.exe`, `cygwin-console-helper.exe` — never decides: the class filter already passed); out of tree, when the title contains a `MINIMIZER_TARGET_TITLES` entry (`cc1.exe`, `python.exe`, case-insensitive) or the owner image is in `ORPHAN_TARGET_IMAGES` (`conhost.exe`, `cygwin-console-helper.exe`) with its parent absent from the census.
- Hide = `ShowWindow(SW_HIDE)` on every pass, logged once `process: console window hidden` (class, image, pid, title); else logged once `process: console window seen, not hidden`. No minimize, cloak or move for consoles.

## Capture and git (`capture.rs`)
- `run_captured(program, args, cwd, console, timeout, envs) -> io::Result<Captured{exit_code: Option<i32>, stdout, stderr}>`: Job Object, tree kill at the deadline (`exit_code: None`), pipes drained with a 10 s bound. Moved from `verify_gate` (callers: `verify_gate`, `state_sync`).
- `git(dir, args, &GitOpts{timeout: Option<Duration>, scrub_env, env}) -> io::Result<Captured>`: `Program::Git`, hidden window, stdin null. `Err` = git did not start (missing git or `dir`). `scrub_env` removes `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`; `env` is applied after the scrub. `timeout: None` = no deadline.
- `git_text(..) -> Result<String, String>`: trimmed stdout on exit 0, else `Err(stderr, or stdout when stderr is empty)`; spawn failure `Err("git <args>: <io error>")`; timeout `Err("git <args>: timed out")`.
- `snapshot_tree(dir) -> Result<String, String>`: tree sha of the worktree as it stands now (tracked edits, untracked files, deletions; gitignored files excluded). `add -A` lands in a temp `GIT_INDEX_FILE` inside the repo's own git dir (`rev-parse --absolute-git-dir` + `saengharness-snapshot-<pid>-<seq>.index`, removed after, also on error), seeded with `read-tree HEAD` (unborn HEAD: empty index first), then `write-tree`. Every call runs with `scrub_env`, so an inherited `GIT_DIR`/`GIT_WORK_TREE`/`GIT_INDEX_FILE` (a hook, a parent git) cannot redirect it; the temp index is set after the scrub. The repo's own index, refs and history stay untouched: no commit object, no ref, no hook. Used by the main-only repos design ([main-only-repos](designs/main-only-repos.md) D2). Every `Err` names the git subcommand, `dir` and git stderr; logged ERROR `op=git.snapshot_tree`.
- Callers (ROADMAP §5.6): `git_guard::git`, `claude::run::git_diff_stat` (`git`, no timeout, as before); `work::git::git` (120 s, per-call `env`); `sloppy_guard::run_git` (20 s, stdout whatever the exit code); `verify_gate::git` and `state_sync` (`run_captured`).
- Not on it: `rule_check::git` and `repo_identity::SystemGit` (`git -C <repo>`, 5 s, stderr null, `Option` out, behind the `Git` trait seam with a fake in tests).
- WARN `process: pipe read failed` / `process: tree kill fell back to the job` / `process: output drain timed out` carry `op=process_capture`.
- Tests: `crates/common/tests/process_git.rs` (16: ok, non-zero exit, deadline, scrub + env, missing dir; `snapshot_tree`: tracked edit, untracked add, delete, gitignored, tracked-but-ignored stays, index untouched, temp index removed, clean == `HEAD^{tree}`, no new ref/commit, unborn HEAD, non-repo `Err`). Smoke S11.223 `tests/smoke_git_runner.rs`.

## Log lines
- INFO `process: lock` path, pid, outcome=acquired; INFO `process: lock held` pid, outcome=declined; WARN `process: lock takeover, killing holder` pid, image; WARN `process: lock file not written` path, error.
- WARN `process: lock release failed` path, error, reason — `InstanceLock` drop could not delete its lock file; stale lock is reclaimed by the pid check.
- INFO `process: kill tree` pid, ms, outcome=gone; WARN `process: kill tree not confirmed` pid, ms, still, outcome=alive; WARN `process: kill refused` pid, own, reason=protected; INFO `process: kill all active` count.
- WARN `process: job object skipped` reason; WARN `process: job assign skipped` pid, reason.
- INFO `process: bot job joined` nested, outer_kill_on_close, outer_breakaway (`Option<bool>`: the limit flags of the job we were born in, `QueryInformationJobObject(NULL)` before joining; `None` = not nested or unreadable); WARN `process: bot job skipped` reason = job not created | AssignProcessToJobObject failed; INFO `process: bot job released` killed, cleared; WARN `process: bot job members not killed` reason=pid list unreadable; WARN `process: bot job release failed` reason=kill-on-close not cleared.
- DEBUG `process: spawn` program, exe; WARN `process: spawn skipped` program, error (resolve failed).
- INFO `process: console ensure hidden` action, attached; INFO `process: console minimizer` outcome started|skipped, reason; WARN `process: console minimizer not started` error; WARN `process: console minimizer pass failed` reason=panic; INFO (state changed) or DEBUG `process: console minimizer heartbeat` gate, jobs, terminals, grace.
- INFO once `process: console window hidden` / `process: console window seen, not hidden` class, image, pid, title; INFO once `process: console cursor overlay hidden` hwnd.

## Tests
- Run: `cargo test -p common process`, or all with `cargo xtask test` ([test](dev-scripts.md#test)).
- `kill.rs` (fake `KillOps`, fake clock): `kill_signature_is_backward_compatible`, `is_protected_covers_idle_system_and_self`, `tree_pids_collects_descendants`, `surviving_pids_filters_dead`, `kill_returns_true_when_tree_disappears`, `kill_retries_survivors_individually_then_true`, `kill_returns_false_and_warns_when_pid_survives`. New: `kill_skips_verification_when_snapshot_empty`, `kill_refuses_protected_root`, `kill_never_touches_own_process`, `kill_catches_child_spawned_after_census`.
- Other unit tests: `console.rs` 10 (`console_action`, `should_scan`, `window_verdict`, `minimizer_start_flag_resets_on_spawn_failure`), `lock.rs` 6 (parse, held rule, acquire/release, declined takeover), `snapshot.rs` 3 (edge timing), `registry.rs` 3, `spawn.rs` 2 (flags, `repo_test_command_passes_quotes_through_cmd`), `program.rs` 1 (`which_prefers_pathext_over_extensionless_shim`).
- Integration, Windows only: `crates/common/tests/process_kill.rs` `kill_process_tree_kills_a_real_cmd_ping_tree`. `RepoTestCommand("ping -n 30 127.0.0.1")` via `std_command`; waits up to 5 s for a `ping.exe` (by image) in `tree_pids(root)`; kills with `KillConfig{deadline_s: 2.0, poll_s: 0.1}`; asserts true, under 2 s, shell and ping gone. `pid_alive` is census-based: pid reuse gives a false failure, never a false pass.
- Integration, Windows only: `crates/common/tests/process_bot_job.rs` `a_release_kills_the_old_children_and_lets_the_successor_outlive_the_bot`: re-runs its own test exe as `helper` (env `SAENGHARNESS_BOT_JOB_HELPER`) so the job never holds the test runner; helper joins, spawns ping (old), releases, spawns ping (successor), prints `pids old=.. successor=.. killed=[..]`; asserts `killed=[old]`, old gone within 5 s, successor alive 500 ms after the helper exits. Mutation reds seen: `the release killed something else: pids old=384 successor=22120 killed=[]`, `successor 1308 died with the old bot`.
- Smoke S9.15 `tests/smoke_tray.rs` `a_hard_killed_host_takes_its_child_tree`: `TerminateProcess` on `saengharness tray-host`, its cmd + ping tree gone within 5 s. Red before the bot job: `processes left after a hard kill: {16024, 20668, 7552}`.
- Untested: `JobObject::new`/`assign` alone ([Testing](architecture.md#testing) asks for a Windows Job Object test), `live_proc`, `confirm_takeover`, `ensure_hidden_console`, the minimizer thread and its Win32 side effects.

## Design notes
- Kill: `TerminateProcess` on held handles, 3 passes + one re-snapshot. No taskkill anywhere ([Open](architecture.md#open) 3).
- Protected root (0, 4, own pid) refused, returns false; own subtree pruned.
- Console: attached count 0 = leave; gate injected as `GateState`; a failed minimizer spawn resets the start flag.
- Program search: a name with an extension is tried as-is only; unset PATHEXT tries only the bare name.
- Lock: 3-line body with the creation time; held needs the live image to equal our exe; confirm injected; unreadable lock = `Err`.
- Takeover kills only the lock pid's tree.
- Non-Windows kill, snapshot, console and lock liveness: compile-only no-ops.

## Deviations from the design (unresolved)
- Job Object: design = the bot's own job (KILL_ON_JOB_CLOSE + BREAKAWAY_OK, bot inside) + one nested job per backend job, `TerminateJobObject` primary, taskkill fallback ([Spawn and processes](architecture.md#spawn-and-processes), [Process layer](architecture.md#process-layer)); code = the [bot job](#bot-job) (bot inside, since 2026-10-24) + per-child `JobObject`, tree kill primary (`!kill` unchanged), no taskkill.
- Lock: design = `pid\nimage\n` written atomically; code writes 3 lines with plain `fs::write`, so two simultaneous starts can both win.
- Console: design moves a terminal-launched bot to a new console before hiding ([Lifecycle](architecture.md#lifecycle)); code leaves a shared console visible.

## Open
- `snapshot.rs:140` ponytail: one `OpenProcess` per process per census, cost unmeasured, paid by the minimizer every 0.15 s while a job runs; a pid reused between the ToolHelp walk and its open gets the new process's time. Measure once M3 feeds a live gate (M2.6 boot passes `GateState::default`); upgrade = `NtQuerySystemInformation(SystemProcessInformation)` (creation times in one call).

## Known failures
- Bot job test hung 60 s, then `BrokenPipe` (2026-10-24).
  - Symptom: `a_release_kills_..` waited for EOF on the helper's stdout; after `break` the helper failed `error: io error when listing tests: Os { code: 232, kind: BrokenPipe .. }`.
  - Root cause (confirmed): the successor ping inherits the helper's stdout pipe, so EOF waits for ping; dropping the reader early closes the pipe under libtest's later output.
  - Fix: read up to the `pids ` line, keep the reader alive until `helper.wait()` (`crates/common/tests/process_bot_job.rs`).
  - Lesson: a child spawned with inherited stdio keeps the parent's pipe open; never wait for EOF on a process whose children outlive it.
  - Round 2 (2026-10-28, confirmed): under `RUST_TEST_THREADS=1` (the coverage gate's serial
    mode, inherited by the helper) libtest prints its `test <name> ... ` prefix before the test
    body, so the `pids` text landed mid-line, `starts_with("pids ")` never matched, and the
    loop read to EOF again (59.5 s, the successor ping's natural lifetime; `no old in ""`).
    Fix: match by substring (`contains("pids old=")`); live smoke `tests/smoke_bot_job.rs`
    (S9.39) pins the serial mode. Red: serial repro 59.5 s / green 0.67 s; gate on common
    473/473 (100%), line coverage 87.9%.
  - Lesson (round 2): never parse libtest-wrapped stdout by line start; with serial threads
    the harness prefix precedes the body in the same line.
- Real tree kill terminated only the root (found on `m1/process` before merge).
  - Symptom: integration test `ping pid <n> still alive after kill`.
  - Root cause (confirmed): `process_snapshot` wrote `created: 0`, so the time-validated `edge_ok` rejected every edge and the member set was the root alone.
  - Fix: fill each entry's creation time in the snapshot (`pid_created`, `crates/common/src/process/snapshot.rs`).
  - Guard: [`kill_process_tree_kills_a_real_cmd_ping_tree`](#tests) asserts the shell's `ping.exe` child is gone; its `conhost.exe` sibling would not prove a descendant kill.
  - Lesson: a kill test must assert that a grandchild, picked by image, died — not just the root.

## Gotchas
- Env is inherited as-is: the caller scrubs the returned `Command` (test-bot allowlist `KEEP` in `xtask/src/test_bot.rs`, [Open](architecture.md#open) 37; token/PAT removal and the Git `usr\bin` PATH prepend per [Process layer](architecture.md#process-layer)).
- `kill_on_drop` and `Child::kill` end the direct child only; a tree needs `kill_process_tree` or the job.
- The kill blocks: from async code call it via `tokio::task::spawn_blocking`.
- The root pid is trusted (only 0/4/own refused): a stale pid kills whatever reused it, with its tree. `ChildRegistry` stores bare pids: keep the `Child` (its handle pins the pid) until the kill returns, then `discard`.
- Dead root: the kill returns true and kills nothing; its orphans die only via the job. `assign` right after spawn; a grandchild spawned before `assign` escapes the job (inferred).
- `live_proc` reads the image into 260 u16: an exe path of 260+ chars reads as dead, so the lock is never held and our own `created` is 0.
- `JobObject` is `!Send` on Windows (raw `HANDLE` wrapper), `Send` elsewhere: keep it on one thread or wrap it before sharing.
- Windows Terminal as the default terminal: `SW_HIDE` cannot hide a WT tab; the deploy must start hidden ([Open](architecture.md#open) 24).
- `kill_retries_survivors_individually_then_true`: the retry pass re-terminates every held handle ([Design notes](#design-notes)).
- [check-runtime](dev-scripts.md#check-runtime): the minimizer's `"python.exe"` literals pass only via the `ALLOWED` pair (`crates/common/src/process/console.rs`, `"python.exe"`) in `xtask/src/check_runtime.rs`; moving or renaming `console.rs` breaks it. Launcher-name fixtures (`"node.exe"`) stay inside the top-level `#[cfg(test)] mod`.
- Maintenance: change `crates/common/src/process*` and this page in the same commit (symbols, constants, flags, log strings, test names); recheck both design-note lists when M3 wires per-job jobs (lock, console and restart rechecked at M2.6: [lifecycle](lifecycle.md)); every fixed Win32 failure gets a Known failures entry.
