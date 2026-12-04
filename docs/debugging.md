# Debugging the installed bot (owner reports)

Playbook for an agent handed "job `<id>` broke" (usual) or a bare symptom (rare). Log reading
details: [logging debug recipe](logging.md#debug-recipe-agents); `diag` flags:
[dev-scripts](dev-scripts.md#saengharness-diag-log).

## How the owner runs the bot (owner, 2026-10-26)
- Production = installed `saengharness.exe`: `%LOCALAPPDATA%\Saengharness\saengharness.exe`, data dir =
  that folder (`saengharness.db`, `logs\saengharness.log*`, `sessions\`, `dumps\`). Not `cargo run`,
  not the test bot (`.dev\`).
- Always installed by double-clicking `install.cmd` in the main checkout
  ([install](dev-scripts.md#install)): release build from `main`, startup task.
  `target\release\` stays, with the exe's PDB until the next build there; after that rebuild at the
  installed commit for symbols (below).
- A fix reaches the owner only after merge to `main` + owner reinstall. Say so in the report.
- Install trouble: `%LOCALAPPDATA%\Saengharness\logs\install-*.log` (lines `admin=`, `cwd=`,
  `breakaway`).

## Triage: owner gave a job id (8 hex)
Run against the installed data dir: `saengharness` on PATH or the full exe path above. One batch:
1. `saengharness diag job <id>`: every record + duration. Note the last line and its time.
2. Channel id from those records (`channel=`), then `saengharness diag thread <channel>`:
   `pending_jobs` row = job never finished; transcript rows; claude jsonl paths.
3. Is the process alive? PowerShell:
   `Get-Process saengharness | Select Id,StartTime,CPU,@{n='Threads';e={$_.Threads.Count}}` and
   `(Get-Item "$env:LOCALAPPDATA\Saengharness\logs\saengharness.log").LastWriteTime`.
4. Classify by the log after the job's last line:

| After the job's last line | Process | Class | Next |
|---|---|---|---|
| other jobs/loops keep logging | alive | job-local stall or error | WARNING/ERROR lines of the job, `diag feature <prefix> --level warning`, [watch](watch.md) |
| nothing from anyone, `process: alive` stops | alive | whole-runtime hang | [hang](#whole-runtime-hang-process-alive-log-silent) |
| nothing, next boot `boot: previous run ended unclean` | dead | killed | [exit trace](logging.md#exit-trace) incidents |
| `Unhandled exception in thread` | either | panic | its `location` / `trace` fields |

## Triage: no job id
- `saengharness diag log -n 60 --level WARNING` (add `--since HH:MM` when the owner gives a time),
  or `saengharness diag feature job --level warning` to list job ids, then the job-id path above.
- Time of the symptom + `diag thread <channel>` when the owner names a thread.

## Whole-runtime hang (process alive, log silent)
- Since branch 2026-10-26-142009 the [runtime watchdog](logging.md#runtime-watchdog) writes
  `%LOCALAPPDATA%\Saengharness\dumps\saengharness-<pid>-stall-*.dmp` itself after 30 s and logs ERROR
  `watchdog: runtime stalled`. Use that dump; capture by hand only when none exists.
- Capture a live dump (PowerShell, no extra tool; flags = full memory | handles | thread info |
  unloaded modules):
```powershell
Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices; using Microsoft.Win32.SafeHandles;
public static class Dmp { [DllImport("dbghelp.dll", SetLastError=true)] public static extern bool MiniDumpWriteDump(IntPtr h, uint pid, SafeFileHandle f, uint type, IntPtr e, IntPtr u, IntPtr c); }
'@
$id = (Get-Process saengharness).Id; $p = Get-Process -Id $id
New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\Saengharness\dumps" | Out-Null
$path = "$env:LOCALAPPDATA\Saengharness\dumps\saengharness-$id-hang-$(Get-Date -Format yyyyMMdd-HHmmss).dmp"
$fs = [IO.File]::Create($path)
[Dmp]::MiniDumpWriteDump($p.Handle, $id, $fs.SafeFileHandle, 0x2 -bor 0x4 -bor 0x1000 -bor 0x20, [IntPtr]::Zero, [IntPtr]::Zero, [IntPtr]::Zero); $fs.Close()
```
- Capture before the owner restarts the bot; the dump (~130 MB+) holds tokens: never share,
  never stage, delete when done.
- Thread states first (cheap): `(Get-Process -Id $id).Threads | Group-Object ThreadState,WaitReason`.
  All `Wait` + CPU flat = deadlock/park, not a busy loop.
- Debugger: `winget install Microsoft.WinDbg`; `cdb.exe` lives in
  `C:\Program Files\WindowsApps\Microsoft.WinDbg_*_x64__8wekyb3d8bbwe\amd64\` (not on PATH).
- Symbols: find the installed commit (exe `LastWriteTime` vs `git log --format="%h %ci" main`,
  or `install-*.log` time), then
  `git worktree add --detach ../saengharness-wt/dbg-<sha> <sha>` + `cargo build --release -p saengharness`
  there (copy root `config.toml` in first: builds embed it; never read its values). A PDB from a
  nearby commit also works with `.symopt+0x40` (load mismatched PDB) when the functions on the
  stack did not change. Remove the worktree after.
- Stacks:
  ```powershell
  $env:_NT_SYMBOL_PATH = "<worktree>\target\release;srv*$env:TEMP\symcache*https://msdl.microsoft.com/download/symbols"
  & $cdb -z $dmp -c ".symopt+0x40; .reload /f /i saengharness.exe; ~*k 60; q" 2>&1 | Out-File $env:TEMP\stk.txt -Encoding utf8
  Get-Content $env:TEMP\stk.txt | Select-String 'Id:|saengharness!' | select -first 200
  ```
  Write to a file, then grep; `~<n>k 80` for one thread.
- Read stacks for: `Mutex::lock_contended` (who waits) + the thread holding that lock inside
  `block_on` / `block_in_place` / an HTTP call (who holds); tokio workers all in `park_condvar`
  with none in the IO/timer driver = the runtime cannot make progress, timeouts never fire.
  Example: [incident 2026-10-26](claude-accounts.md#incident-2026-10-26-whole-bot-hang-usage-lock-vs-tokio-driver).
- After the fix: `lock waited` (caller `file:line`) and `claude-usage: http deadline` lines name
  slow holders before they become hangs.

## Fix loop (repo rules apply)
- Branch + worktree per [AGENTS.md](../AGENTS.md#git-owner-2026-10-21-branch-rule-2026-10-26);
  red test first, smoke `tests/smoke_<feature>.rs` reproducing the failure for real.
- Add log lines that would have named the cause ([convention](logging.md#agent-log-convention-owner-2026-10-22)),
  record the incident (symptom, cause confirmed/suspected, fix, commands, lesson) in the feature
  doc, link it here when it adds a new class.

## Gotchas
- `diag` reads the configured data dir: run the installed exe (or `--config` its config), not a
  dev build pointing at `.dev\`.
- `diag job` matches the id as a word; the 8-hex id in a Discord card is the job id, the long
  number is the channel id.
- A dump taken after restart shows the new process: useless for the hang.
