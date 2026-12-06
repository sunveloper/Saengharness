# Backend CLI auto-update

Status: draft, waiting for owner approval (2026-12-06).

## Goals
- The bot keeps the 4 backend CLIs current: `agy`, `claude`, `codex`, `grok`.
- An update runs only while no process of that CLI is running (bot turn or owner's own terminal).
- Each run logs before/after version, the command result, and any failure. Nothing fails silently.

## Non-Goals
- No download or install logic in the bot: each CLI's own official update command does the work.
  This keeps the change inside each provider's terms (AGENTS.md "Backend terms").
- No version pinning or rollback. No CLI install when it is missing.
- agy-fast keeps its own updater (`bot::agy::fast_update`).

## Findings (this machine, 2026-12-06)
| CLI | path | version | update command |
|---|---|---|---|
| agy | `%LOCALAPPDATA%\agy\bin\agy` | 1.5.25 | `agy update` |
| claude | `~\.local\bin\claude.exe` (native install) | 2.1.334 | `claude update` |
| codex | `%LOCALAPPDATA%\Programs\OpenAI\Codex\bin\codex` | 0.173.0 | `codex update` |
| grok | `~\.grok\bin\grok.exe` | 1.0.97 | `grok update` |
- The bot already turns auto-update off on its own spawns: grok `--no-auto-update`
  (`crates/bot/src/grok.rs`), agy `AGY_CLI_DISABLE_AUTO_UPDATE=true` (`agy/usage.rs`).
  So nothing updates the CLIs today unless the owner runs the update command.
- Windows cannot replace a running `.exe`. "Not running" has to cover every process on the
  machine, not only the bot's jobs.

## Design
- New module `crates/bot/src/cli_update.rs`, one loop in `lifecycle/wiring.rs` (same shape as
  the agy-fast loop: first check `CLI_UPDATE_FIRST_DELAY_S` = 600 after boot, then every
  `CLI_UPDATE_HOURS` = 24; 0 = off). Each check runs through a `run_guarded`-style
  `tokio::spawn`, so a panic is logged and the loop goes on.
- Per CLI, in order agy, claude, codex, grok:
  1. Skip if the CLI is not found on PATH. Log INFO `op=cli_update.skip cli=<x> reason=not_installed`.
  2. Busy check: `common::process::snapshot::process_snapshot()` contains an image named
     `<cli>.exe` (grok also counts `agent.exe` under `~\.grok\bin`), or `Jobs::running_channels()`
     has a channel whose resolved backend uses this CLI. Busy: skip with
     `reason=busy`, and retry on the next short tick (`CLI_UPDATE_RETRY_MIN` = 30) until the
     day's run succeeds.
  3. Hold a per-CLI update lock. While the lock is held, a new job on that backend waits
     (bounded by the update timeout) and does not spawn. This closes the gap between
     the busy check and the update.
  4. Run `<cli> --version`, then the update command, then `--version` again.
     `CLI_UPDATE_TIMEOUT_S` = 300, no window (`ConsoleMode::NoWindow`), kill the tree on timeout.
     Set `MSYS_NO_PATHCONV=1` and pass argv directly.
  5. Log INFO `op=cli_update.done cli=<x> from=<v1> to=<v2> exit=<code> ms=<t>`, or
     ERROR `op=cli_update.fail cli=<x> step=<version|update|timeout> exit=<code>
     stderr_tail=<last 300 chars> next="retry next interval"`.
- Config keys (in `config.example.toml`, read through `keys::`):
  - `CLI_UPDATE_HOURS = 24`
  - `CLI_UPDATE_RETRY_MIN = 30`
  - `CLI_UPDATE_TIMEOUT_S = 300`
  - `CLI_UPDATE_CLIS = ["agy","claude","codex","grok"]`: drop a name to leave that CLI alone.
- `!status`/dashboard: not in scope. The log lines are the record.

## Implementation plan
1. W1 `cli_update.rs`:
   - Pure helpers: `is_busy(snapshot, cli, running_backends)`, `update_argv(cli)`, `parse_version(stdout)`.
   - Runner trait for the spawn so tests use a fake.
   - Loop body with the per-CLI lock.
   - Tests in `crates/bot/tests/cli_update.rs` (register in `tests/all.rs`):
     - busy from a snapshot image;
     - busy from a running job;
     - idle runs update with the right argv;
     - a failing update logs the fail result and does not stop the other CLIs;
     - the timeout path;
     - a panic is guarded.
2. W1 wiring: loop in `lifecycle/wiring.rs`. Job start waits on the per-CLI lock in
   `jobs.rs`, at the spot where the backend is resolved.
3. Docs:
   - new `docs/cli-update.md`;
   - README row;
   - `docs/config.md` keys;
   - `config.example.toml`;
   - a one-line link from `docs/agy.md`, `docs/claude.md`, `docs/codex-cli.md` and `docs/grok-cli.md`.

## Verification
- `cargo test -p bot --test all -- cli_update`
- `cargo xtask gate --only check-config`
- Live, after the owner rebuilds and restarts: about 10 min after boot the log has one
  `op=cli_update.done` or `op=cli_update.skip` line per CLI. Record it in `docs/spikes.md`.

## Risks
- A broken upstream release can break a backend until the next fix. There is no rollback.
  The owner can drop that CLI from `CLI_UPDATE_CLIS` and reinstall it.
- `claude update` on a package-manager install may refuse ("update through the package
  manager"). That shows up as an ERROR line and causes no harm.
- The owner's own terminal session of a CLI blocks its update (by design, because the exe is locked).
