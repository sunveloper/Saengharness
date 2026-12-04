# Error webhook

- Where: `crates/common/src/error_webhook.rs` (reporter format v4).
- Public: `install`, `spawn`, `WebhookLayer` (tracing `Layer`; `flush`, `flush_blocking`), `Options`, `Transport`, `ReqwestTransport`, `VERSION` = `"4"`, `WORKER_THREAD` = `"error-webhook"`.
- `Transport`: `trait Transport: Send + Sync + 'static { fn post(&self, url: &str, body: Vec<u8>) -> impl Future<Output = Result<(u16, Duration), String>> + Send; }`; `Ok((status, wait))` = HTTP status and the wait before the next post, `Err` = no answer (connect error, timeout).
- Tests: `crates/common/tests/error_webhook_report.rs`, `error_webhook_panic.rs`, `log_tool_webhook.rs`; smoke `tests/smoke_error_webhook.rs` (S11.182, S11.183, S11.192).
- Reference: utility `utility/core/error_webhook.py` (`REPORTER_VERSION` 4) is the format source since 2026-11-17 (owner).
- Boot order, `LogGuard`, panic hook, redaction rules: [logging](logging.md). Design: [architecture](architecture.md#logging-redaction-error-webhook).

## Install
- Setting `SAENGHARNESS_ERROR_WEBHOOK_URL`, default `""` = off. Read by `src/main.rs` `boot` (`[saengharness] error_webhook_url` in `config.example.toml`); `error_webhook.rs` reads no setting.
- `install(url, app, version, redactor, shared_dir) -> io::Result<Option<WebhookLayer>>`: url trimmed, blank gives `Ok(None)`. `shared_dir` = the logs dir (`boot`: `paths.logs_dir`; `init_tool`: `SAENGHARNESS_LOGS_DIR`), claims go to `<logs>/error-webhook/`. Pass the layer to `log::init(.., Some(layer))`, which filters it to ERROR.
- `app`: webhook username and `Debug this error in {app} {version}`. `boot` passes `"Saengharness"` and `CARGO_PKG_VERSION`.
- Worker: std thread `error-webhook` with its own current_thread runtime, so it posts before the bot runtime starts and after it stops.
- `ReqwestTransport`: timeout 5 s, User-Agent `DiscordBot (error_webhook, 4)`, `Content-Type: application/json`, errors without the URL (`without_url`).
- `spawn(options, transport)`: worker as a task on the current tokio runtime (panics outside one); tests only.

## Child processes
- Owner 2026-11-17: every error anywhere in Saengharness reaches the webhook, children included. `log::init` keeps the URL of the layer it got; `log::child_env()` then adds `SAENGHARNESS_LOG_WEBHOOK` (`log::WEBHOOK_ENV`) next to `SAENGHARNESS_LOGS_DIR` and `SAENGHARNESS_LOG_LEVEL`. The bot passes that env to the claude CLI (`claude_env.rs`, so its hook and MCP children get it) and to every `saengharness harness` turn (`harness_turn.rs`; harness sub-agents inherit it). Webhook off at boot = no env var.
- `log::init_tool(redactor, app, version)` (`src/main.rs` `init_tool_log(role)`) installs the layer from that env: app `Saengharness harness` | `Saengharness ctx` | `Saengharness hook` | `Saengharness mcp`, so the username and `Debug this error in ...` name the process; version `CARGO_PKG_VERSION`. Blank or unset: no webhook. Install failure: WARN `log: tool webhook off` (error, reason) in the log file.
- The URL is added to the child's redactor (`add_value`) and its env name ends in `WEBHOOK`, so `Redactor::from_settings` over the env masks it too; it is never logged.
- Harness lines: the harness logs through its own `harness::log::Logger` (stderr, not `tracing`). Each `error` line is also emitted as a `tracing` ERROR (`location` = the logger's caller, fields JSON as one `fields=` pair), so the harness child's webhook layer reports `Agent execution failed`, `Tool X crashed`, `Giving up ...` (`run::give_up_log`), `browser: own Chrome failed`, `glob: worker failed`. warn/info/debug stay on stderr only. A run the bot will idle-retry (`SAENGHARNESS_BOT_IDLE_RETRY=1`) logs its idle trip and give-up as WARN: no alert for a turn the bot recovers ([harness](harness.md)).
- Per process: the in-memory dedupe (600 s), rate cap (10/min) and the dead-webhook switch live in each process; since 2026-11-19 the shared claim files dedupe one error text across the bot and every child on one logs dir ([below](#quota-filter-and-shared-dedupe-owner-2026-11-19)). Each child's `LogGuard` drop waits up to 3 s for its queued reports (`tool` drops it before `process::exit`).
- Not covered: a panic or ERROR in a process the bot did not start with `child_env` (the claude CLI and agy themselves are not Rust; their failures reach the bot as turn results, which the bot logs).
- `Options::new(url, app)`: version `""`, empty redactor, `dedupe` 600 s, `per_minute` 10, `jitter: fn() -> f64` random 0..1 (tests pin it), `shared_dir` `None`.
- `flush(timeout).await` / `flush_blocking(timeout)`: `true` once every queued report was posted or given up, `false` on timeout.

## Quota filter and shared dedupe (owner 2026-11-19)
- Why: grok `personal-team-blocked:spending-limit` (`You have run out of credits ...`) posted 5 alerts on 2026-11-19 03:39-04:11 and the Claude `session limit` card text 4 on 2026-11-18, each from its own short harness child, so the per-process dedupe never matched.
- `is_quota(text)` (pub): lowercase text holds both words of a `QUOTA_PAIRS` pair, `("out of", "credit")` or `("session", "limit")`, any provider, any LLM, Thai text around them included. Read over `Record::text` (title, message, every `name=value` pair: the harness puts the provider answer in `fields=`), after redaction. Still in the log file; only the post is skipped.
- `claim(dir, key, window) -> bool` (pub): `create_new` an empty file `<dir>/<key>`; exists with an mtime younger than `window` = `false` (already posted); older = mtime renewed, `true`. Each claim prunes the other expired files. Any file error = `true` (fail open). No logging (runs inside the logger).
- Key `Record::text_key`: `{fp}-{FNV-1a 64 of the text with ASCII digits as #}` (`resets 20:50`, pids and ports do not split one error). The in-memory fp dedupe still runs first, so different texts from one call site inside 600 s stay one report per process, as before.
- Races: two processes on a fresh key both call `create_new`; the OS lets one win, so it posts once. Two on an expired key may both renew and post (rare: twice, not once). A clock jump backwards keeps a claim fresh longer (inferred).

## Event fields
- Reported: every ERROR event from any target, except events on thread `error-webhook` (no report loops).
- Reserved: `message`; `kind` (title, fingerprint); `trace` (traceback tail); `function`; `location` = `path:line` (non-numeric line: whole value as path, line `?`); `log.target`, `log.module_path`, `log.file`, `log.line` (tracing-log records). `error`: title text when `kind` is set, else a context pair. Every other field is a context pair `name=value`.
- Defaults: `path`/`line` = call site (`?` when missing); `function` = module path (tracing records no function name); thread name, else `?`.
- Caught error with a trace: `tracing::error!(kind = "ConfigError", error = %err, trace = %bt, "loading config failed")`.

## Embed v4
- Body: `username` = app cut to 80; `allowed_mentions` = `{"parse": []}`; one embed, no fields: `title`, `description`, `color` 0xE74C3C (red; 0x8B0000 = 9109504 dark red when `kind` is `panic`, utility `COLOR_CRITICAL`), `timestamp` UTC RFC 3339 with micros (`2026-10-20T02:15:02.481000+00:00`), `footer.text` = `fp {fp} · error_webhook v4`.
- Title: `{kind}: {first line of error}` (`{kind}` alone when error is empty), else `ERROR: {first line of message}`; cut to 256.
- Description: human part, then one copyable agent block:

~~~text
{message}
📍 `{last 2 parts of path}:{line}` in {function}
🕒 `{local YYYY-MM-DD HH:mm:ss}`
🔖 {pairs joined " · "}
⚠ Same error repeated {n} more time(s) since the last report.
⚠ {n} report(s) dropped by rate limits before this one.
```text
Debug this error in {app} {version}. Find the root cause before fixing.
error: {title}
message: {message}
where: {path relative to cwd}:{line} in {function} (logger {target}, thread {thread})
context: {pairs joined " "}
seen: {timestamp} (local {YYYY-MM-DD HH:mm:ss}), host {host}, {OS} {ARCH}, pid {pid}, fp {fp}, repeated {n} more
traceback (tail):
{trace tail}
```
~~~

- `🕒` and `(local ..)`: the same instant as `timestamp`, in the machine's local zone (`chrono::Local`, format `%Y-%m-%d %H:%M:%S`), utility `discord_card.stamp`.
- Optional: `🔖` and `context:` only with pairs; `⚠ Same…` and `, repeated {n} more` only when repeated > 0; `⚠ … dropped…` only when dropped > 0; `traceback (tail):` only with a non-empty `trace`.
- Cuts (`cut`: counts chars, not bytes; over the limit keeps the first `limit - 1` chars, then `…`): human message 300 (`HUMAN_MESSAGE_MAX`); agent `message:` value 500 (`AGENT_MESSAGE_MAX`, prefix not counted); whole `🔖`, `error:`, `where:` and `context:` lines 300 each, prefix included (`LINE_MAX`); every other line uncut. The trace keeps its tail (starts `…`), sized so the description stays within 4096 chars.
- Pairs: `name=value` in field order.
- Triple backticks in message, title, pairs and trace become `'''`, so they cannot close the block.
- `host` = `host_name()` (pub: also the [dashboard](dashboard.md) title) = env `COMPUTERNAME`, else `HOSTNAME`, else `?`; `{OS} {ARCH}` = `std::env::consts` (`windows x86_64`).

## Fingerprint
- FNV-1a 64 (offset `0xcbf29ce484222325`, prime `0x100000001b3`) over `{kind, else ERROR}|{path}|{function}|{line}` after redaction, `{:016x}`, first 10 chars.
- Keys the call site, not the text: different messages from one `error!` line inside `dedupe` count as repeats of one report.

## Guards (emit, on the logging thread)
- The record is built and redacted first, then, in order:
1. Sink dead (an earlier 401/403/404): drop silently.
1. Quota answer (`is_quota` over title, message and pairs): drop silently, no count.
2. Same fp queued less than `dedupe` (600 s) ago: count a repeat, no post; the next report of that fp says `repeated {n} more`.
3. `per_minute` (10) reports already queued in the last 60 s: count a drop.
3. `shared_dir` set and `claim(dir, text_key, dedupe)` false: count a repeat on this fp when it has an entry, no post.
4. `seen` map over 500 entries: prune entries older than `dedupe`.
5. Build the payload, redact every JSON string again, `try_send` on the queue (tokio mpsc, 100); full or closed: count a drop.
- The drop count rides on the next queued report, plus reports the worker lost (pause, failed post) with the drops they carried.

## Delivery (worker)
- Per report: up to 4 posts (`MAX_429_RETRIES` = 3). Each `Transport` wait is capped at 30 s (`MAX_WAIT`) before the 429 jitter multiply, so a 429 sleep reaches just under 60 s.
- 2xx: posted; when `X-RateLimit-Remaining` is `0`, sleep `X-RateLimit-Reset-After` (missing: 0 s, unparsable: 1 s) before the next report.
- 429: sleep `retry_after` from the JSON body (default 1 s) × (1 + jitter), post again.
- 401, 403, 404 (`DEAD_STATUSES`): sink dead until restart. Other statuses: report lost. Both sleep the 1 s wait `ReqwestTransport` returns for non-2xx first.
- Transport error: report lost, no sleep.
- 4 × 429: report lost, posting paused 60 s; reports dequeued while paused are lost and counted.
- `flush` waits on a pending counter: +1 per queued report, -1 when the worker is done with it.

## Strings (WARN, target `common::error_webhook`)
- Sinks: log file, plus console when stdout is a terminal (`common` is an `APP_TARGETS` prefix: [logging.md](logging.md#levels-and-sinks)); never posted (the webhook layer takes ERROR only).
- `error_webhook: post failed: {err}` (err redacted, URL as `[webhook-url]`)
- `error_webhook: Discord answered HTTP {status}; reporting off until restart`
- `error_webhook: Discord answered HTTP {status}`
- `error_webhook: gave up after 3 rate-limit retries; pausing 60 s`

## Redaction
- The webhook URL in any text becomes `[webhook-url]` (it may not be a known secret yet), then the `Options` redactor runs.
- Before any cut: message, target, path, function, thread, kind, error, trace and each whole `name=value` pair (so `GITHUB_TOKEN=value` still matches `ENV_ASSIGN`; a name outside its fixed list, e.g. `MY_TOKEN=value`, is masked only as a known value or a shape: [logging.md](logging.md#redaction)). A secret cut in half would no longer match.
- After the build: every string in the JSON body, again.

## Panic path
- Panic event fields and `trace` format: [logging.md](logging.md#panic-hook). Embed: title `panic: {first line of error}`, `📍` from `location` and `function`, traceback tail from `trace`; `where:` logger `common::log`.
- Main-thread panic: unwinding drops `LogGuard`, which waits up to 3 s for the post. Under `panic = "abort"` the process dies before the post (inferred); root `Cargo.toml` sets no `panic`, so unwind.
- Panic on thread `error-webhook`: logged to the file (console too on a terminal), not posted (thread guard); the worker is gone, later reports fail `try_send` and are counted, never posted (inferred).

## Tests (`cargo test -p common --test <file>`)
- `error_webhook_report.rs` (1 `#[test]` + 22 `#[tokio::test]`, 20 with `start_paused = true`; utility v4 format: `human_part_and_seen_line_carry_the_local_time`, `a_panic_is_dark_red_and_any_other_error_red`): fake `Transport` (`FakePost`: status queue, records bodies; `GatedPost`: semaphore); axum on `127.0.0.1:0` for `ReqwestTransport` (`/empty` 204 + empty bucket 1.5 s, `/left` and `/plain` 204 no wait, `/limited` 429 `retry_after` 2.5 s). The panic case is `error_webhook_panic.rs` (next bullet); `test_429_*` renamed `http_429_waits_and_retries`, `http_429_retry_wait_is_jittered`. Rust-only: `secret_cut_at_a_limit_never_leaks_its_head` (Python redacted only the built payload). `install_also_reports_errors_from_extra_loggers` runs through `log::subscriber`: library WARN not sent, library ERROR sent.
- `error_webhook_panic.rs` (1 `#[tokio::test]`, own binary: global subscriber): serde_json unwrap panic on thread `parse-settings`; `📍` names `error_webhook_panic.rs` and `error_webhook_panic::parse_bad_json`; title starts ``panic: called `Result::unwrap()` on an `Err` value``; backtrace only in the agent block; color 0x8B0000; `log::child_env()` then carries `SAENGHARNESS_LOG_WEBHOOK`. Ports `test_location_is_the_app_frame_not_the_stdlib_frame` (:75).
- `log_tool_webhook.rs` (1 `#[test]`, own binary): `init_tool` with `SAENGHARNESS_LOGS_DIR` + `SAENGHARNESS_LOG_WEBHOOK` set posts an ERROR to a local HTTP webhook as `TestApp harness 9.9.9`; the URL never reaches the log file.
- `crates/harness/src/log.rs` `an_error_line_is_also_a_tracing_error_and_a_warning_is_not`.
- 2026-11-19: `quota_answers_from_any_provider_are_never_posted`, `the_same_error_from_two_processes_is_posted_once` (two layers on one shared dir), `a_claim_blocks_inside_the_window_and_expires_after_it` (`#[test]`, real file mtimes, fail open).
- Smoke `tests/smoke_error_webhook.rs`: S11.192 three real harness children on one logs dir (a quota refusal posts nothing, two equal refusals post once); S11.182 a real `saengharness harness run` child (provider 400 → `Agent execution failed`) posts to a local webhook, embed read back; S11.183 the same turn against the real Discord webhook in env `SAENGHARNESS_SMOKE_ERROR_WEBHOOK_URL` (skips with `SKIPPED: ...` when unset; never read from config.toml).

## Deviations from utility
- Color: tracing has no CRITICAL, so 0x8B0000 marks a panic only (`kind = "panic"`, the unhandled case utility submits as CRITICAL, `error_webhook.py:516-522`); every other ERROR is 0xE74C3C. The 🕒 line and `(local ..)` follow utility (`:358-371`).
- Fingerprint FNV-1a, not sha1 (`:92-98`).
- `seen:` shows `{OS} {ARCH}`, not system, release and interpreter version (`:158-162`); host from env, not `socket.gethostname()` (`:280`).
- Plain events: `📍` = call site, `function` = module path; utility walks exc_info to the deepest app frame (`_location`, `:79-89`). Only panics, and events that set `location`/`function`, name the app frame.
- kind, trace and context come from event fields, not exc_info and `extra`.
- Redaction before the cuts and on the payload; utility redacts the built payload only (`:330`).
- Every target's ERROR is reported; utility covers its own logger plus the `also` loggers (`:403-420`; `also=(discord,)`, `tray.py:254`). `install` has no logger or `also` parameter.
- No close sentinel (`:392-400`): `LogGuard` drop runs `flush_blocking` (timeout: [logging.md](logging.md#boot-wiring-srcmainrs)); utility `flush` defaults to 5 s (`:382-390`).
- No `handleError` (`:337-338`).
- Timestamp always has 6 fraction digits; utility `isoformat()` of `record.created` drops them at 0 µs (`:194-196`).
- Rust-only: the `error-webhook` thread guard.
- Design conflicts, not in architecture `## Open`: architecture lists fp = sha1; it says "3 failures in a row pause it 60 s", code pauses after one report's 4 posts all got 429.

## Gotchas
- Boot order, events before `init`: [logging.md](logging.md#gotchas).
- The URL is a credential (anyone can post with it): never commit it. Never-log rule: [logging.md](logging.md#gotchas).
- `main` returning `Err`: [logging.md](logging.md#boot-wiring-srcmainrs).
- `flush_blocking` (and `LogGuard` drop) inside the runtime that runs a `spawn` worker blocks that worker until the timeout; `install`'s worker has its own thread. Async tests: `layer.flush(..).await` before asserting.
- `repeated` is read after the 500-entry prune: when that prune drops this fp's expired entry, its repeat count is lost (utility read it before the prune).
- `USER_AGENT` hardcodes `4`: a version bump changes `VERSION` and `USER_AGENT`.
- Two processes posting to one webhook share Discord's rate bucket; jitter spreads their 429 retries.
- Maintenance: update with any change to `error_webhook.rs` (limits, layout, guards, delivery, strings) and when `src/main.rs` wires `install`.
