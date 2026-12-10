# Logging and redaction

- Where: `crates/common/src/log.rs`, `crates/common/src/redact.rs`.
- `common::log`: `init`, `init_tool`, `child_env`, `LOGS_DIR_ENV`, `LEVEL_ENV`, `WEBHOOK_ENV`, `subscriber`, `capture`, `Early`, `replay`, `origin`, `install_panic_hook`, `LogGuard`, `LOG_FILE`, `MAX_BYTES`, `KEEP_DAYS`, `prune`, `APP_TARGETS`.
- `common::redact`: `Redactor`, `SharedRedactor`, `global`, `reset`, `known_secret_values`, `scrub`.
- Tests: `crates/common/tests/log_file.rs`, `log_panic.rs`, `log_tool_webhook.rs`, `redact_rules.rs`, `redact_scrub.rs`.
- Read back: `common::log::read` (`saengharness diag log`, [dev-scripts](dev-scripts.md#saengharness-diag-log)).
- ERROR reports to Discord: [error-webhook](error-webhook.md). Design: [architecture](architecture.md#logging-redaction-error-webhook).

## Boot wiring (`src/main.rs`)
`boot` in `src/main.rs`, run by bare `saengharness` (`config migrate` skips it):
1. `log::capture(|| { repair::bootstrap(..)?; config::load(..) })`: no logs dir yet, so a scoped subscriber keeps each event as `Early { level, text = message + fields, at }`; a `trace` field is dropped. Load `Err`: the kept lines go to stderr, then `error: {err}` + `Fix it and start again.`, exit 1.
2. `Paths::from_settings`; logs dir = `paths.logs_dir` (`<data>/logs`).
3. `redact::global().replace(Redactor::from_settings(pairs))`: `pairs` = process env (`vars_os`, non-UTF-8 skipped) + `Settings::file_values` (every file layer, shadowed values included).
4. `error_webhook::install(SAENGHARNESS_ERROR_WEBHOOK_URL, "Saengharness", CARGO_PKG_VERSION, redact::global().clone())` (blank url: `None`).
5. `log::init(&paths.logs_dir, level, redact::global().clone(), webhook)`: `level` = `log::parse_level([saengharness] log_level)` (`SAENGHARNESS_LOG_LEVEL`), unknown text = INFO; after the replay INFO `boot: log level level=<L>` or WARN `boot: log level key= value= fallback=info reason=`: installs the global subscriber, the `log`-crate bridge (`LogTracer`) and the panic hook.
6. `log::replay(early)`: each kept event again at its level, target `common::log`, redacted, timestamped at replay, `at=` = the original call site ([origin stamp](#origin-stamp)).
7. A multi-thread tokio runtime runs `bot::lifecycle::run` ([lifecycle](lifecycle.md#boot-run)); the runtime drops ahead of the `LogGuard` (the guard's drop waits up to 3 s for queued webhook reports). `BootError`: logged (`AlreadyRunning` WARN, else ERROR), then `error: {err}`, exit 1.
- Test: `tests/boot.rs` (built exe, env cleared to `KEEP` + `DISCORD_BOT_TOKEN`/`DISCORD_CHANNEL_ID` = `""`: repair INFO and old-name WARNING reach `<data>/logs/saengharness.log`; an env secret is redacted out of the warning's path; exit 1 with `error: DISCORD_BOT_TOKEN is not set in the environment or config.toml.`, never a Discord login).
- Secret known only later (minted token, fetched key): `redact::global().add_value(v)`.
- `init` twice: `Err` (global subscriber already set). Tests use `log::subscriber` + `tracing::subscriber::with_default`.
- `main` returning `Err` prints to stderr only, never to the log or the webhook: `tracing::error!` it first.

## Tool subprocesses (`saengharness hook|mcp|ctx|harness`)
- Children of the claude CLI (hooks, MCP servers, `ctx run` from its Bash) and `saengharness harness`
  turns: no config load, so they find the log through env `SAENGHARNESS_LOGS_DIR` (`LOGS_DIR_ENV`).
  `init` records its logs dir (and the webhook URL when it got a webhook); `log::child_env()`
  returns the env pairs; `ClaudeEnv::run` and the harness turn add them to the child env.
- `init_tool(redactor, app, version)` (`src/main.rs` `init_tool_log(role)`): same `saengharness.log`,
  level from env `SAENGHARNESS_LOG_LEVEL` (`LEVEL_ENV`, passed by `child_env` with the logs dir;
  unset = INFO), file only (stdout is their JSON-RPC / hook protocol), panic hook on. ERRORs post
  to the webhook in env `SAENGHARNESS_LOG_WEBHOOK` (`WEBHOOK_ENV`) as `Saengharness <role>`
  ([error-webhook](error-webhook.md#child-processes)). Redactor = env secrets plus
  `SAENGHARNESS_MEMORY_TOKEN` and the webhook URL. Logs dir env unset or file unopenable: logs
  nothing (and posts nothing), the tool still runs.
- Never rotates (`RotatingFile.rotates = false`); reopens the file per entry, so after the bot
  rotates the next line lands in the new base file.
- Lines carry the feature prefix (`read-gate:`, `mcp:`, `ctx:`) and the [origin stamp](#origin-stamp) with `src=tool`. `saengharness diag feature
  read-gate` / `diag feature mcp` read them.
- Test: `log_tool_webhook.rs` (own binary: `init_tool` posts an ERROR to a local webhook from the env); `tests/ctx_cli.rs` `mcp_memory_logs_to_the_bot_file_only_when_the_env_names_it` (the helper unsets `SAENGHARNESS_MEMORY_*`: a host that exports the memory API env made `mem_search` succeed and no `mcp: tool failed` line was written; fixed 2026-10-28).

## Log file
- `<logs_dir>/saengharness.log` (`LOG_FILE`). `subscriber` runs `create_dir_all(logs_dir)` and opens the file at once: a bad dir fails `init`, not a later write.
- Append; one `write_all` per entry under a poison-tolerant mutex; size counted in memory, re-read from metadata on (re)open.
- Rotation (owner 2026-11-05: daily + size cap, keep 3 days): before a write, `size > 0 && (day != today || size + entry >= MAX_BYTES)` (10 MiB = 10_485_760) rotates. `day` = local date of the base file's mtime at open (empty file: today). An entry over the cap still lands whole in an empty file.
- Rotate: rename the base to `saengharness.log.rotating`; when that fails (another process holds it), stop: entries keep going to the base. Else rename it to the first free `saengharness.log.<day>`, `.<day>.1`, `.<day>.2`, ... (`<day>` = `YYYY-MM-DD` of the entries inside), then `prune`; the next write reopens the base.
- Retention `prune(dir, today)`: deletes archives older than `KEEP_DAYS` (3: today and the 2 days before) — dated ones by the name's date, legacy numbered `.1`..`.3` (pre-2026-11-05) by mtime. Runs on each rotate and when the bot's subscriber opens (boot); tool subprocesses never prune. Other files in the dir are left alone. Not a config key: a const, like `MAX_BYTES`.
- `read::rotated(base)`: every archive on disk oldest first (numbered `.3`..`.1`, then dated by date and part), then base.
- Write error: stderr `log: write failed: {err}`; that entry is lost, logging goes on.

## Levels and sinks
- `level` is a parameter; the bot's comes from `[saengharness] log_level` (owner 2026-11-06: `debug` | `info` default | `warn` turns the debug INFO off | `error`; `log::parse_level`). Test `log_file.rs` `the_log_level_setting_picks_what_reaches_the_file`, `ctx_cli.rs` `a_tool_subprocess_logs_at_the_level_the_bot_passes`; smoke S11.142 `tests/smoke_log_level.rs`.
- `APP_TARGETS` (`saengharness`, `common`, `bot`, `memory`, `harness`) log at `level`; a target matches by string prefix (tracing-subscriber `Targets`).
- File: every other target (serenity, reqwest, tokio, `log`-crate records) at WARN and up (ERROR only when `level` is ERROR).
- Console (stdout): only when stdout is a terminal; `APP_TARGETS` at `level`, libraries off; write errors ignored.
- Webhook layer, when passed (bot: `init`; children: `init_tool` from env): ERROR from every target.

## Entry format
- `[{local %Y-%m-%d %H:%M:%S,%3f}] [{LEVEL}] {message}`, then ` {name}={value}` per field, then `\n`.
- LEVEL: `ERROR`, `WARNING` (not `WARN`), `INFO`, `DEBUG`, `TRACE`.
- Field `trace` goes on the lines after the entry (end trimmed, then `\n`); `log.*` fields (tracing-log call site) are skipped.
- The whole entry is redacted, file and console, by the `SharedRedactor` passed to `init`.
- Then the [origin stamp](#origin-stamp): ` pid=<n> src=<kind> at=<module>@<file>:<line> thread=<name>`.
- Example: `[2026-10-20 09:15:02,481] [WARNING] slow stage job=7 pid=4120 src=bot at=bot::jobs@crates/bot/src/jobs.rs:88 thread=tokio-runtime-worker`.

## Origin stamp
- One function for every logger: `common::log::origin` (`Origin::fields` / `Origin::suffix`, `Source`). Bot `LineLayer` and the harness logger both call it; a new log sink must too, never format its own pid/site.
- Fields (always this order): `pid` (`std::process::id()`), `src` (`bot` = bot process, `tool` = `saengharness hook|mcp|ctx` child via `init_tool`, `harness` = `saengharness harness run` stderr), `at` (`<module>@<file>:<line>` of the call site; `<file>:<line>` when the module is unknown), `thread` (only a named thread: `main`, `tokio-runtime-worker`, ...).
- Rust has no function name at a call site: module path + file:line replace it. `tracing` supplies both from `event.metadata()`; harness lines use `#[track_caller]` (`Logger::log` / `stderr`), so `at` is the caller of the logger, no module.
- Harness line: `[<ISO UTC>] [harness:<lvl>] <msg> {<fields JSON incl. pid, src, at, thread>}`; the fields object is always present now. Stamp is a string value (`\"pid\":\"123\"`).
- Timestamp: every sink already has one (bot/tool local `%Y-%m-%d %H:%M:%S,%3f`, harness UTC ISO). `diag` regex `HEAD` (`log/read.rs`) reads only the prefix, so the stamp does not break it; `diag job|feature` grep still finds messages and fields.
- Boot events: `log::capture` keeps each event as `Early { level, text, at }` (`at` = original `<module>@<file>:<line>`); `log::replay` re-logs it with the reserved field `origin_at`, which `LineLayer` renders as `at=` (never printed as a field). `pid`/`thread` are the replay's (same process, same boot thread). Test: `log_file.rs` `replayed_boot_events_keep_their_original_call_site`.
- Tests: `origin.rs` unit tests, `crates/common/tests/log_file.rs` (`line_format_follows_logging_setup`), `crates/harness/src/log.rs` (`line_carries_pid_source_and_call_site`), smoke `tests/smoke_log_origin.rs` (real exe as `mcp memory`).

## Agent log convention (owner, 2026-10-22)
The log is read by AI agents debugging the bot, not by humans. Every feature follows this; a
feature doc lists its own lines under `## Log lines`.
- Where: every entry point (command arm, job step, click handler, boot step, background tick
  that acts, public fn another module calls to make a decision) and every decision branch:
  early return, fallback, retry, silent skip, `let _ =` / `.ok()` / `unwrap_or_default()` that
  drops an error. Pure helpers and parsers (no I/O, no decision the owner sees) stay silent.
  Enforced by `cargo xtask check-silent` in pre-commit ([check-silent](dev-scripts.md#check-silent)).
- Levels:
  - INFO: entry + outcome of each feature step (what was chosen and why).
  - WARN: fallback, retry, degraded path, skipped step, dropped error. Never silent.
  - ERROR: real faults only (lost data, broken invariant, unexpected failure). ERROR posts to the
    owner's Discord webhook ([error-webhook](error-webhook.md)): never for an expected condition.
  - DEBUG: per-poll / per-chunk noise; written only with `log_level = "debug"`.
- Owner rule (2026-11-06, `backend_rules.md` "Logging for debugging"): a failure point logs the
  underlying error (`%error`), not just its replacement message; a `map_err(|_| ..)` /
  `unwrap_or_else(|_| ..)` that hides a cause WARNs it first (2026-11-06 audit: `mcp_memory`
  answer not JSON, `work/azdo` JSON body, `agy_api` tool_call arguments, `llm` generate body).
- Message: stable English `"<feature>: <event>"`, lower-case feature prefix, no interpolated
  values in the message (values go in fields) so `grep "<feature>: "` finds every line.
  Feature prefixes: `boot`, `lifecycle`, `gateway`, `dispatch`, `cmd`, `job`, `backend`, `claude`,
  `claude-account`, `claude-usage`, `session-limit`, `agy`, `ctx`, `mcp`, `hook`, `runner`,
  `watch`, `progress`, `clear`, `session`, `transcript`, `rules`, `thread-name`, `dashboard`,
  `out`, `outbox`, `edit-queue`, `router`, `card`, `attachments`, `config`, `store`, `process`,
  `llm`, `experience`, `continuity`, `registry`, `repo-identity`, `memory`, `memory-store`, `codegraph`, `memory-api`, `read-gate`, `memory-search`, `memory-inject`, `memory-feed`, `feature-usage`, `craft`, `post-turn`, `llm-feedback`, `explorer`, `capabilities`, `state_sync`,
  `rule check`, `rule hook`, `eval`, `eval-ui`, `eval-host`, `goal`, `learning`, `skills`, `hook`,
  `repo-identity`. Harness (`crates/harness`, own `crate::log::Logger`, not `tracing`): `prompt`,
  `skill`, `terminal`, `ask_user`, `read_files`, `glob`, `code_search`.
- Fields (`tracing` key = value; reuse these names): `job` (job id), `channel` (channel or
  thread id), `backend`, `model`, `account` (masked), `session` (backend session id), `ms`
  (elapsed), `message_id` (Discord message id; never a field named `message`: the fmt layer
  prints it in place of the event text, guard `crates/bot/tests/log_fields.rs`), `outcome` (`ok` | `error` | `skipped` | `killed` | …), `reason` (why a branch was
  taken), `error` (`%e`), `len` (text length), `count`, `path`.
- Text: never a whole prompt/reply; `len` plus at most 120 chars (`preview`). Never a secret: the
  redactor scrubs known values, but do not rely on it for tokens read at runtime.
- Read it: `saengharness diag feature <prefix> [-n N] [--level L]`, `saengharness diag job <id>
  [--file F]...`, `saengharness diag thread <channel> [-n N]`, `saengharness diag log --grep
  "<feature>: "` ([dev-scripts](dev-scripts.md#saengharness-diag-job)).

## Debug recipe (agents)
Owner bug report (job id, hang, installed exe): start at [debugging](debugging.md).
1. Find the id. Job id: 8 hex chars, in the Discord reply/card or `diag feature job --level
   warning`. Thread id: the Discord channel/thread id (`channel=` field), or the folder name under
   `<data>/sessions/`.
2. `saengharness diag thread <channel>`: its log lines, session dir files, `transcript` /
   `pending_jobs` rows and claude jsonl paths. A `pending_jobs` row = a job that never finished
   (crash or still running).
3. `saengharness diag job <id>`: every record of that job across rotated logs, plus duration.
   WARNING lines name the fallback or skip taken (`reason=`, `error=`).
4. `saengharness diag feature <prefix> --level warning`: the same feature's trouble across all jobs
   (prefixes above), e.g. `claude`, `store`, `llm`.
5. Claude CLI raw turns: `<home>/.claude*/projects/<dir naming the cwd>/*.jsonl` (paths listed by
   `diag thread`; one dir per config dir/account). Read a slice, never the whole file.
6. Transcript row with `result(len=0)`: the backend returned empty non-error output. No row for a
   turn: the result was an error (rows are written for non-error results only) or it was a
   repo-instruction turn (writes none); the job's log lines say which.

## Panic hook
- `install_panic_hook()`, run by `init`, `Once` per process: logs the panic, then calls the previous hook (std prints to stderr). Covers every thread, main and tokio workers included.
- Event: ERROR, target `common::log`, message `Unhandled exception in thread {thread}` (`<unnamed>` when unnamed); fields `kind` = `panic`, `error` = payload text (`Box<dyn Any>` when not a string), `location`, `function`, `trace`.
- `trace`: `Backtrace::force_capture()` (ignores `RUST_BACKTRACE`), frames between `__rust_end_short_backtrace` and `__rust_begin_short_backtrace`, outermost first: `stack backtrace (most recent call last):`, per frame `\n  {symbol}` + `\n      at {path:line:col}`, then `\nthread '{thread}' panicked at {raised location}:\n{error}`.
- App frame: path free of `/rustc/`, `/registry/src/`, `/git/checkouts/` (`\` read as `/`). `location` = raised `file:line`, or the innermost app frame's `file:line` when the raise sits in std or a dependency; `function` = innermost app frame symbol, else `?`.
- Nothing in the hook may panic: a panic inside it aborts the process.

## Redaction
- `Redactor::redact(text)`: each known value, as a plain substring, becomes `[redacted:env]`, longest first; then `scrub`. Empty in, empty out.
- Known values (`known_secret_values(pairs)`, `Redactor::from_settings(pairs)`): name upper-cased and split on `_`, some segment ends with `TOKEN`, `KEY`, `SECRET`, `PAT`, `PASSWORD` or `WEBHOOK` (`PATH` no, `APIKEY` yes); value trimmed, at least 12 chars (`MIN_VALUE_LEN`, chars not bytes), not a placeholder (lower-cased start `your-`, `<`, `$`, `%`, `{`, `***`). Deduped, longest first.
- `add_value(v)`: same trim, length, dedupe and order rules; no name check.
- `SharedRedactor`: `Arc<RwLock<Redactor>>`; clones share one list; `replace` swaps the whole list (startup, settings re-read); poison-tolerant. `Debug` prints the count only.
- `global()`: process-wide `SharedRedactor`, empty until `replace`; `reset()` empties it (tests).
- `scrub(text) -> (String, hits)`: shapes become `[redacted:{kind}]`, in this order:
  - `private-key` `(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----` (first: a shorter pattern must not eat its body)
  - `anthropic-key` `\bsk-ant-[A-Za-z0-9_\-]{20,}`
  - `openai-key` `\bsk-[A-Za-z0-9_\-]{20,}`
  - `github-token` `\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{36,}`
  - `github-pat` `\bgithub_pat_[A-Za-z0-9_]{50,}`
  - `slack-token` `\bxox[baprs]-[A-Za-z0-9\-]{10,}`
  - `aws-key-id` `\b(?:AKIA|ASIA)[0-9A-Z]{16}\b`
  - `google-key` `\bAIza[0-9A-Za-z_\-]{35}\b`
  - `discord-token` `\b[MNO][A-Za-z0-9_\-]{23,26}\.[A-Za-z0-9_\-]{6}\.[A-Za-z0-9_\-]{27,}`
  - `bearer` `(?i)\bBearer\s+[A-Za-z0-9._\-]{20,}`
  - `conn-string` `(?i)\b(?:postgres(?:ql)?|mysql|mongodb(?:\+srv)?|amqp|redis)://[^\s:@/]+:[^\s:@/]+@`
  - `jwt` `\beyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}`
  - `stripe-key` `\b(?:sk_live|rk_live|sk_test)_[A-Za-z0-9]{24,}`
  - `gitlab-token` `\bglpat-[A-Za-z0-9_\-]{20,}`
  - `huggingface-token` `\bhf_[A-Za-z0-9]{30,}`
  - `npm-token` `\bnpm_[A-Za-z0-9]{36}\b`
  - `google-oauth-token` `\bya29\.[A-Za-z0-9_\-]{20,}`
  - `sendgrid-key` `\bSG\.[A-Za-z0-9_\-]{22}\.[A-Za-z0-9_\-]{43}`
- Then env assignments (`NAME=value`, `NAME: "value"`) for `DISCORD_BOT_TOKEN`, `AZDO_PAT`, `ANTHROPIC_API_KEY`, `CERAMIC_API_KEY`, `DEEPSEEK_API_KEY`, `GITHUB_TOKEN`, `OPENAI_API_KEY`, `SERPAPI_API_KEY`, `SERPER_API_KEY` (value `[^\s"'\\,}]{8,}`): value becomes `[redacted:env]`, name kept; values starting `os.`, `process.env`, `$`, `%`, `<`, `{`, `***`, `your-` stay.
- Then URL credentials `scheme://user:pw@` (any scheme; password only, `[redacted:url-password]`) and `Cookie:` / `Set-Cookie:` header values holding `name=value` (`[redacted:cookie]`).
- `scrub_keyed(text)`: opt-in generic rule, not part of `scrub`: any name passing `is_secret_name` in env / JSON / query form, value 8+ chars with a letter and no placeholder, becomes `[redacted:env]`. Used only by the memory store when `[memory] redact_keyed_values` is on ([config](config.md)).
- Replacements hold no quote, backslash or newline: scrubbed JSON/JSONL still parses.
- Applied to: every log entry; the webhook record before its cuts and the payload after ([error-webhook](error-webhook.md#redaction)); every Discord send and edit through `bot::out` (content, embeds, V2 TextDisplay, attached text files; architecture sec2 deviation 4; [out](out.md)).

## Tests (`cargo test -p common --test <file>`)
- `log_file.rs` (6 `#[test]`): repo root untouched; missing logs dir created; line format regex; library WARN in, INFO out; app INFO in, DEBUG out; message, field and trace redacted, trace on the next lines; size cap rolls into `.<today>`, `.<today>.1` under 10 MiB, contiguous, nothing dropped; a base from an earlier day rolls over to `.<that day>` on the first write; `prune` keeps 3 days (dated by name, numbered by mtime, other files kept) and runs at open. `log_read.rs` `rotated_files_oldest_first` pins the read order. Smoke S8.21 `tests/smoke_log_retention.rs`.
- `log_panic.rs` (1 `#[test]`, own binary: the hook logs through the global subscriber): thread `boom-thread` divides by zero; asserts `[ERROR] Unhandled exception in thread boom-thread`, `attempt to divide by zero`, app frame `log_panic::divide` before `thread 'boom-thread' panicked at`.
- `redact_rules.rs` (12 `#[test]`; `global_lock` serializes tests on `global()`): covers the redaction rules (the empty-string case only: Rust takes `&str`). Discord send wrapping is tested in [out](out.md#tests).
- `redact_scrub.rs` (5 `#[test]`): covers the scrub shapes, incl. openai-key, github-pat, google-key, discord-token cases. Not covered: scrubbed JSONL still parsing (needs state sync `build_snapshot`).

## Design notes
- Path: `<logs_dir>/saengharness.log`, the caller's dir (design `<data>/logs/`).
- Console only on a terminal. Every library target reaches the file at WARN.
- Fields and `trace` lines in the entry; every entry redacted.
- Rotation is daily plus a 10 MiB cap with 3-day retention; it moves the base aside first and skips when it cannot.
- One panic hook for all threads; main logs `Unhandled exception in thread main`.
- No faulthandler log and no event-loop error handler. A panicking tokio task goes through the panic hook (inferred).
- Redact: explicit pairs, not `os.environ`; no lazy cache: `global()` stays empty until `replace`; `&str` only; the Discord redaction lives in `out`.
- Per-job logs are not built here (architecture: one log per job).

## Runtime watchdog
- Why: 2026-10-26 hang ([claude-accounts](claude-accounts.md#incident-2026-10-26-whole-bot-hang-usage-lock-vs-tokio-driver)): process alive, every tokio worker waiting, nothing logged.
- `crates/bot/src/runtime_watchdog.rs`; `spawn(<data>/dumps)` in `lifecycle.rs` before `tray::attach`. Heartbeat = tokio task every `BEAT` 5 s (a timer: stops when no worker drives IO/timers); std thread `runtime-watchdog` checks every `CHECK` 10 s; stall = heartbeat older than `STALL_S` 30 s; `Watch::check` gives the verdict, `report` logs it (and on a stall writes the dump, returning its `io::Result<PathBuf>`).
- On stall: full minidump `<data>/dumps/saengharness-<pid>-stall-<YYYYMMDD-HHMMSS>.dmp` (`MiniDumpWriteDump`, full memory + handles + thread info, ~130 MB+), newest `KEEP_DUMPS` 3 kept. Dumps hold tokens: never share. Read: [claude-accounts](claude-accounts.md#incident-2026-10-26-whole-bot-hang-usage-lock-vs-tokio-driver) `Hang diagnosis`.
- Lines: INFO `watchdog: started` (stall_s); ERROR `watchdog: runtime stalled` (stalled_s, dump = path | `failed: <error>`, hint), once per stall; WARN `watchdog: runtime recovered` (stalled_s = worst age); INFO `watchdog: check skipped` (overslept_s, reason `machine sleep`: check woke 30 s+ late, not a stall); ERROR `watchdog: thread spawn failed`.
- Gap (corrected 2026-11-17: the worker is its own thread `error-webhook` with its own runtime, `error_webhook::install`, so a stalled bot runtime does not stall it; the text below is the 2026-10-26 reading, unverified since): the error webhook reporter is a task on the same runtime, so during a stall the ERROR reaches the log file only; Discord gets it after recovery (never if it stays stuck).
- Tests: `crates/bot/tests/runtime_watchdog.rs` (`Watch::check` verdicts; `report`: real dump + prune to `KEEP_DUMPS` oldest-first, dump error returned, recovery/skip write nothing; `spawn` beside a healthy runtime); smoke S9.38 (real dump on a blocked runtime).

## Exit trace
- Why: a killed process logs nothing; the next boot has to say the previous run died.
- `crates/bot/src/exit_trace.rs`; wired in `lifecycle::run_with` right after `bot.hold_lock(lock)` (a second instance never touches the rows); rows in bot.db `loop_runs`: `run:heartbeat` every `BEAT` (300 s), `run:clean_exit` after `boot: shutdown` (every controlled end: tray Exit, restart hand-over, gateway stream end).
- `previous(heartbeat, clean)`: no heartbeat `First`; clean >= heartbeat `Clean`; else `Unclean { last_heartbeat }` (death is within 5 min after it).
- Lines: INFO `boot: previous run ended clean` / `boot: previous run unknown (first heartbeat)`; WARN `boot: previous run ended unclean last_heartbeat=<local time> reason=...`; INFO `process: alive rss_mb=` every 15 min; INFO `process: clean exit marked`; INFO `process: exit code=0` (`src/main.rs`, bot returned); WARN `boot: exit trace off` (db unreadable).
- Windows events (logged only, default handling unchanged): tray window WARN `tray: windows session ending (WM_QUERYENDSESSION)` / `tray: WM_ENDSESSION ending=`; `SetConsoleCtrlHandler` WARN `process: console ctrl event event= name=CTRL_CLOSE|CTRL_LOGOFF|CTRL_SHUTDOWN|...` (returns FALSE, the default handler still ends the process).
- Outer job at boot: `process: bot job joined nested= outer_kill_on_close= outer_breakaway=` ([process](process.md#bot-job)). `outer_kill_on_close=Some(true)` = the bot dies when the job's owner (the terminal that ran the installer) closes.
- Tests: `crates/bot/tests/exit_trace.rs` (verdict table; red by mutation `>=` to `>`: `left: Unclean { last_heartbeat: 10 } right: Clean`); smoke S9.25.

### Incident 2026-10-24: installed bot died silently twice
- Symptom: last log lines 18:30:31 and 20:38:54, then nothing until the next `cargo xtask install` (20:02, 20:56), whose `stop:` found no pid. No panic, no `tray: menu`, no Windows Application crash event; `idle:restart` row 14:20:59 (not an idle restart).
- Root cause: suspected, not confirmed. Every boot logs `nested=true`: the bot is born inside the installer's job; the install wizard (elevated pwsh) stays at "press any key to close"; closing it closes a kill-on-close job, if that job has the flag (not readable: elevated, access denied).
- Fix: logs above (the next death prints `boot: previous run ended unclean` plus the outer job flags); `xtask install` `detach` adds `CREATE_BREAKAWAY_FROM_JOB`, retries without it on access denied (debug line `start: breakaway denied; started inside the job`) ([dev-scripts](dev-scripts.md#install)).
- Lesson: check `outer_kill_on_close` in the boot line first; `Some(true)` with `outer_breakaway=Some(false)` means the installer's window owns the bot's life. Corrected 2026-10-25: `Some(false)` does not clear it, the flags are the innermost job's only (incident below).

### Incident 2026-10-25: installed bot killed by a parent job's idle restart
- Symptom: last log line `00:10:06` (`claude-usage: fetched`), last `run:heartbeat` 00:10:03, no `process: alive` at 00:15:03, no `process: clean exit marked`, no console ctrl / `WM_ENDSESSION` line, no Windows Application crash event, no System sleep/shutdown event.
- Root cause: confirmed by contrast. The hosting bot's log `00:14:55 self-restart (idle 30 min)` lands in the death window. That install (`install-20261024-234336.log`) ran from a hosting-bot session: first line already `admin=True`, `cwd=...\dist\sessions\<thread>` (the hosting bot runs elevated, so no UAC hop), `start: breakaway denied; started inside the job`. The bot sat under the hosting bot's job (`KILL_ON_JOB_CLOSE`, no `BREAKAWAY_OK`) and died when that process exited. The 21:43 install (owner double-click: `admin=False`, then UAC relaunch, `cwd=<repo>`) logged the same `nested=true outer_kill_on_close=Some(false) outer_breakaway=Some(false)` and survived four hosting-bot idle restarts (21:58, 22:28, 22:58, 23:28).
- Fix: none yet. Workaround: install from the owner's own terminal / double-click `install.cmd`, never from a hosting-bot session; or start via the logon task (`schtasks /run /tn Saengharness`), which Task Scheduler owns.
- Commands: `saengharness.db` `loop_runs` row `run:heartbeat` (death within 5 min after it); grep the hosting bot's log for `self-restart (` / `Logged in as` near that time; `install-*.log` lines `admin=`, `cwd=`, `breakaway`.
- Lesson: `outer_*` in `process: bot job joined` read only the innermost job; an ancestor job with kill-on-close still kills the bot. `start: breakaway denied` + install cwd under a hosting-bot session = the bot dies with the hosting bot's next restart.

## Gotchas
- Order: `replace` before `install` and `init`; until then only `scrub` runs and known values reach the log.
- Events before `init` are lost unless logged inside `log::capture` (then `log::replay` after `init`); a panic before `init` reaches only std's stderr hook.
- Value redaction needs 12+ chars. `ENV_ASSIGN` holds the legacy setting names only (no `SAENGHARNESS_*`, no `HARNESS_*`): extend it when a new secret setting lands.
- `ENV_ASSIGN` misses JSON keys: in `"GITHUB_TOKEN": "value"` the `"` after the name breaks the match (it needs the name, optional space, then `=` or `:`); only a known setting value or a shape pattern masks that value.
- Test bot env: the hosting parent exports API keys and ~90 of its own prefixed vars (architecture Open 37): include env pairs in `from_settings` so they are masked.
- Never log settings or env dumps, HTTP headers, tokens or the webhook URL; redaction is the backstop, not the rule.
- `APP_TARGETS` match by prefix: a dependency target starting `bot`, `common`, `memory`, `harness` or `saengharness` logs at the app level (inferred from tracing-subscriber `Targets`). A new workspace crate needs its name here, else its INFO is dropped.
- Windows: renaming the base fails while a process holds it without delete sharing (log viewer, AV): no rotation, the base grows past 2 MiB, every later write retries the rename and reopens the file. Rust std opens files with `FILE_SHARE_DELETE`, so a second saengharness does not block rotation: two writers each count size in memory and rotate each other's entries (inferred). Design start order takes `<data>/saengharness.lock` after the webhook (architecture Lifecycle), so a second instance writes here before it exits.
- Release builds: root `Cargo.toml` sets only `[profile.dev] debug = "line-tables-only"`; release backtraces may lose symbols and `at` lines (inferred): the panic still logs with its raised location, `function` = `?`.
- Times: log entries local, webhook UTC.
- No test emits through the `log`-crate bridge.
- Maintenance: update with any change to `log.rs` or `redact.rs` (path, rotation, filters, format, hook, patterns, name parts, env names), when `src/main.rs` wires boot, and when M2 `out` starts redacting sends.
