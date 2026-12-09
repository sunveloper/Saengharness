# Backend CLI auto-update

Design [backend-cli-update](designs/backend-cli-update.md). Code: `crates/bot/src/cli_update.rs`, loop in `lifecycle/wiring.rs`, lease in `jobs.rs` (job start, after the backend is resolved). Tests: `crates/bot/tests/cli_update.rs` (fake `Runner`; no test spawns a real CLI).

## Flow
- Loop `cli_update::run_loop`: first pass `CLI_UPDATE_FIRST_DELAY_S` after boot, then every `CLI_UPDATE_HOURS` (0 = off). A CLI skipped as busy or failed is retried every `CLI_UPDATE_RETRY_MIN` until it succeeds; one CLI failing never stops the others. Order: agy, claude, codex, grok, filtered by `CLI_UPDATE_CLIS`.
- Per CLI (`update_blocking`, on `spawn_blocking`; a panic logs `step=panic` and counts as failed): not on PATH = skip; busy = skip; else take the write side of the per-CLI `RwLock`, run `<cli> --version`, `<cli> update`, `<cli> --version`.
- Busy (`is_busy`, pure): a process image `<cli>.exe` (case-insensitive; grok also `agent.exe`) in `process_snapshot()`, or a job holding that backend's lease. The owner's own terminal session counts (exe is locked on Windows).
- Lock: `jobs.rs` holds the read side (`cli_update::global().lease(backend)`) for the whole turn; a job arriving during an update waits up to `CLI_UPDATE_TIMEOUT_S`, logs INFO `op=cli_update.wait`, and starts anyway after the timeout (WARN).
- Spawn: `run_captured`, `Program::<Cli>`, argv direct, `ConsoleMode::NoWindow`, env `MSYS_NO_PATHCONV=1`, tree killed at `CLI_UPDATE_TIMEOUT_S`. Only the CLI's own `update`; no download, no package manager (required by Gemini/Antigravity terms for `agy`).

## Keys
`CLI_UPDATE_HOURS`, `CLI_UPDATE_RETRY_MIN`, `CLI_UPDATE_TIMEOUT_S`, `CLI_UPDATE_FIRST_DELAY_S`, `CLI_UPDATE_CLIS`: [config](config.md).

## Log lines
- INFO `op=cli_update.skip cli reason=not_installed|busy|disabled`
- INFO `op=cli_update.done cli from to exit ms`
- ERROR `op=cli_update.fail cli step=version|update|timeout|panic exit stderr_tail next="retry next interval"` (stderr tail <= 300 chars)
- INFO/WARN `op=cli_update.wait cli`

## Gotchas
- Per-turn spawns keep `--no-auto-update` (grok) and `AGY_CLI_DISABLE_AUTO_UPDATE=true` (agy): unchanged; only this loop updates.
- agy-fast has its own updater (`agy::fast_update`).
- `claude update` on a package-manager install may refuse: shows as an ERROR line, harmless.
- No rollback: a broken upstream release stays until the next one; drop the CLI from `CLI_UPDATE_CLIS`.
- Not covered: a `update` or `--version` that prompts on stdin (stdin is null).
- Live 2026-12-06: claude, codex and grok updated in 12-18 s each. agy was skipped as busy: any
  running `agy.exe` (an open ACP session counts) blocks its update until the next retry
  ([spikes](spikes.md#backend-cli-auto-update-live-check-2026-12-06)).
