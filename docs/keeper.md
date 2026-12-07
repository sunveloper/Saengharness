# Keeper (kept processes)

Named background processes a turn can keep running after the turn ends (dev server, watcher). Everything else a turn starts still dies with the turn (bot job object). Design: [agy-usage Part 2](designs/agy-usage.md#part-2-kept-processes-outlive-the-turn). Code: `crates/bot/src/keeper.rs` (registry), `keeper/api.rs` (HTTP, turn env, CLI client), `keeper/ui.rs` (`!kept`, summary line, thread-close stop).

## CLI (run from a turn shell)
`"$SAENGHARNESS_KEEP_EXE" keep <op>`:
- `start <name> [--cwd <dir>] -- <program> [args...]` prints `kept <name> pid=<n> log=<path>`.
- `list`, `log <name> [--tail N]`, `stop <name>`.
Exit 0 ok, 1 refused/unreachable, 2 env missing. Name: `[A-Za-z0-9._-]{1,40}`.

## HTTP API
On the web port (main socket, `lifecycle/wiring.rs` merges `keeper::api::routes`; listed in `web_docs::ROUTES`, [web-routes](web-routes.md), `openapi.yaml`), `/api/keep/{start,list,stop,log}`, `Authorization: Bearer <thread token>`. A token maps to one thread; another thread's name answers 404. Host/Origin check as `kanban_api::local_check`. Loopback only: `/api/keep` is in `lan::LOOPBACK_ONLY`, a LAN peer gets 403 whatever its credential (the only client is the backend child on this machine, `SAENGHARNESS_KEEP_URL` = `http://127.0.0.1:<port>`). Body cap 64 KiB.

## Env (per turn, from `keeper::api::turn_env`)
`SAENGHARNESS_KEEP_URL`, `SAENGHARNESS_KEEP_TOKEN`, `SAENGHARNESS_KEEP_EXE`. Empty when the keeper is off. The harness shell keeps all three (`KEPT_ENV_VARS` in `harness/src/tools/terminal.rs`). Every turn prompt gets `keeper::api::PROMPT_LINE` while the service runs (English only; `jobs.rs` next to the owner-emails line).

## Config (`[keep]`)
`enabled`, `max_per_thread`, `max_total`, `idle_ttl_min`, `log_max_mb` (`config.example.toml`).

## Lifetime
Dies on `stop`, idle TTL (no turn or keep call in the thread; sweep every 60 s), thread archive/lock/delete (`lifecycle::close_gates` -> `keeper::ui::stop_on_close`, reason `thread_closed`), bot exit. `!kill` does not stop it.

## Discord
- `!kept`: card with name, pid, state, uptime and one stop button per running process (`saengharness:kept:stop:<name>`); none = one line. Owner-only click (router owner guard); a name from another thread answers not found. Fixture `tests/fixtures/components/kept.json`.
- Summary card of a job gets `kept: <n>` when the thread has running kept processes (`ui::add_summary_line`).

## Guards
Start refused: cwd outside the turn cwd / repo / `<repo>-wt`; per-thread and total caps; duplicate running name; command hits the owner's rules R1-R5 or has a `deploy` word (R6 not applied). Env: bot's sanitized `cli_env`, no token.

## Logs
`<data>/kept/<thread>/<name>.log` (stdout+stderr, oldest half dropped over `log_max_mb`). Tracing `op=keep.start|stop|exit|env|sweep|shutdown|thread_closed|log`.

## Limits
- Exit is noticed on the next registry read, not by a waiter.
- Linux: no process group helper, so stop kills the leader only; grandchildren can survive. Add setpgid + killpg before shipping on Linux.
- State is in memory: a bot restart stops every kept process.
- The global service (`api::service()`) is one per process.
