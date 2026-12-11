# ge-login-assist: `!ge login` fills the provider name; a GE thread open says why it cannot start

Status: approved 2026-12-11 (owner: A + E); built 2026-12-11 (as-built notes below; doc of record: [ge-web](../ge-web.md#thread-open-check)). Feature doc: [ge-web](../ge-web.md). Parent design: [ge-browser-transport](ge-browser-transport.md) (D5 `!ge login|status`).

## Problem (traced 2026-12-11)
- Owner picks provider `Gemini Enterprise (aipass)`, sends a message in the main channel: reply `⚠️ Anvil error: Agent run error: Not Found`, no thread.
- Log 17:03:35: pre-open ping (`dispatch::ping_before_open` -> `Backends::ping_new_thread` -> `run_harness`) called `/ge/v1/chat/completions`, `llm: stream done ms=1 outcome=error error=Not Found`. 404 in 1 ms = the route was not mounted (`[saengharness] ge_web` off in the running exe; mounted later, `GET /ge/v1/models` = 200 now). Signed-out tab would be 401, blank url 503: every case reaches the owner as a raw harness error.
- Live probe 2026-12-11 (bot Chrome, CDP): GE url while signed out redirects to `auth.cloud.google/signin?continueUrl=<ge url>&wiffid=...` = page `Provider Sign in`, one `input[name=providerName]` (light DOM, no shadow root) + `form button[type=submit]` (`Next`).
  - Wrong name (`bogus-pool/nope`): lands on `auth.cloud.google/signin/<name>`, title `Error 400 (Bad Request)!!1`.
  - Right name (`aip-prd-citizens/aipass`): lands on `de.aipass.net/sign-in` (aipass LINE / Microsoft / Google / Apple buttons).

## Goals
- G1: `[ge_web] provider_name` (new key, default `""`). `!ge login` and the thread-open check type it into the `Provider Sign in` page and press `Next`; blank = skipped (owner types it).
- G2: Owner's `config.toml` (repo root + installed `<exe dir>/config.toml`) gets `provider_name = "aip-prd-citizens/aipass"`.
- G3: Opening a thread on the `ge_web` provider replaces the generic ping with a GE readiness check, one owner-facing message per case:
  1. `ge_web` off (route not mounted): name `[saengharness] ge_web = true` + `[ge_web] url` + `provider_name`, then restart. No thread.
  2. url blank, or the url does not load (navigation error, HTTP >= 400, or a final host outside `APP_HOST` / `LOGIN_HOSTS` / `accounts.google.com` / `auth.cloud.google`): "url invalid" with the configured url. No thread.
  3. Provider page after the fill still on `auth.cloud.google` with title `Error 400` (or still on the provider form): "provider name invalid" with the value. No thread.
  4. Fill accepted (`de.aipass.net` / other login host): card "log in in the bot's Chrome with LINE or Microsoft" + button `Logged in` (✅). No thread yet.
  5. Signed in (`APP_HOST` tab): the normal ping runs, thread opens as today.
- G4: Pressing `Logged in`: re-check; signed in = open the thread with the original message (same path as a normal open) and edit the card to done; still signed out = card says so, button stays.
- G5: `!ge login` reports cases 1-4 with the same texts (shared renderer).

## Non-Goals
- No typing of LINE/Microsoft credentials; aipass login stays by hand (terms exception in AGENTS.md: DOM over CDP, no cookie/token use).
- No change to the `/ge/v1` route, codec or page driver.
- No retry loop on the provider page; one fill per check.

## Design
### D1 Config
- `keys::GE_WEB_PROVIDER_NAME` (`[ge_web] provider_name`), default `""` in `config.example.toml` with comment; `route::Config` gains `provider_name: String` (read in `Config::from_settings`).

### D2 Provider fill + readiness (`ge_web/control.rs`, selectors in `ge_web/selectors.rs`)
- Selectors: `PROVIDER_INPUT = "input[name=providerName]"`, `PROVIDER_NEXT = "form button[type=submit]"`, `PROVIDER_HOST = "auth.cloud.google"`.
- `async fn readiness(ge: &Ge) -> Ready` (I/O): probe/launch Chrome as `login` does today (reuse `login_plan`); pick the GE tab (or open one at `url`); wait for load (poll `location.href` up to 15 s); evaluate page state; when on the provider form and `provider_name` set: focus input, `Input.insertText`, click `Next`, wait up to 10 s for the host/title to change; classify.
- Pure `classify_ready(enabled, url, href, title, has_provider_form, filled) -> Ready`, `Ready = Off | UrlInvalid{url} | ProviderInvalid{name} | NeedsLogin | SignedIn | Failed{step,cause}` + `render_ready(&Ready)` via `t!`. Unit-tested table.
- `!ge login` = `readiness` then `render_ready` (keeps the current port/attach wording inside `NeedsLogin`/`SignedIn`).
- Logs: INFO `op=ge_web.ready outcome=<variant> host= filled=`; WARN `op=ge_web.ready step= cause=`. Provider name may be logged (not a secret); never page text.

### D3 Thread open hook (`dispatch.rs` `ping_before_open`, `explorer.rs` open path via `card_job::open_repo_thread`)
- Before the ping: when the new thread's resolved profile is on the ge_web provider (`Backends::on_ge_web` made reachable as `JobControl::new_thread_on_ge_web(backend, channel) -> bool`), run `ge_web::control::readiness`.
  - `SignedIn`: go on with the ping.
  - `Off`/`UrlInvalid`/`ProviderInvalid`/`Failed`: say `render_ready`, ❌ reaction, no thread (same shape as today's ping refusal).
  - `NeedsLogin`: post the login card (`ge_web/login_card.rs`, custom id `saengharness:ge_login:done:<flow>`), store `PendingOpen{flow, asked MessageRef, author}` in an in-memory map (one per channel, newest wins; lost on restart = owner resends), ⏳ reaction stays.
- Button press (router, pattern of `router/agy_login.rs`): `readiness` again; `SignedIn` = take the pending entry and re-run the main-channel dispatch for that message (refetch by id through `Out`, then the normal handler with the peak gate skipped), edit card to done; otherwise edit card with `render_ready`.
- Explorer open path (`💻 My Computer`): same check; `NeedsLogin` posts the card, its press re-runs `Explorer` open for the stored path.

## Alternatives (owner asked 2026-12-11)
- A (above): check before open; `NeedsLogin` = card + ✅ button; press re-checks and opens the thread with the stored message. Pending map in memory.
- B (lighter): same check and texts; ✅ only re-checks and says "ready, send the message again". No pending map, no re-dispatch (~40% less code). Cost: owner resends.
- C (auto): A plus a watcher: after `NeedsLogin` the bot polls the GE tab host every 3 s (max 10 min, `/json/list` only, no page script) and opens the thread by itself when the tab reaches `APP_HOST`; ✅ stays as a manual fallback. Cost: one background task per pending open, timeout text.
- E (add-on to any): in-thread turns get the same friendly text. `harness_turn` maps a ge_web route error (404 = off, 503 = blank url, 401 = signed out) to `render_ready` text plus a `!ge login` hint instead of `Agent run error: ...`; covers a session that expires mid-thread.
- Recommended: A + E. C only if pressing ✅ feels like a chore.

## Implementation plan
1. D1 config key + `Config.provider_name` + `config.example.toml`; test `Config::from_settings` reads it.
2. D2 selectors, `classify_ready`/`render_ready` (pure, tests in `crates/bot/tests/ge_web_control.rs`), `readiness` I/O, `!ge login` switched to it.
3. D3 `JobControl::new_thread_on_ge_web`, dispatch + explorer hook, login card + router press, pending map; tests: pending map put/take, custom id round trip, dispatch refusal text for `Off` (fake `JobControl`).
4. Docs: `docs/ge-web.md` (Setup step 2, Config, Owner commands, new "Thread open check"), `docs/dispatch.md` pre-open ping line, README row unchanged (no new page).
5. E: `harness_turn` (or the Anvil error path it renders) maps a ge_web route status (404 off, 503 blank url, 401 signed out) to `render_ready` text + `!ge login` hint; pure mapper unit-tested.
6. Owner config: orchestrator sets `provider_name` in repo-root `config.toml` and installed config (not staged).

## As built (2026-12-11)
- `readiness` is `control::check(ge) -> (Ready, Outcome)`; `ready_now()` = check on the installed state. `classify_ready` also takes `provider_name` (it goes into `ProviderInvalid`). `Ready::name()` = log word.
- Route busy (`Api::snapshot().busy`) = `SignedIn` without touching the tab. App host must hold 3 polls (1 s) to count as signed in.
- Card module `ge_web/login_card.rs` (`ge_web::login_card`). Pending map = `login_card::pending()` (static); `PendingOpen{channel, resume}` holds a boxed future factory instead of a MessageRef, so dispatch and explorer share one map.
- Dispatch resume does not refetch the message: the stored `Incoming` goes to `Dispatcher::reopen` (wired in `lifecycle.rs` with `with_reopen`, a `Weak<Bot>`).
- E maps also the `auth_alert` reply for provider `ge_web` (a 401 tags the run `auth` before the mapper sees it). 404 is matched as the text `Not Found` in an error result.
- Owner config (step 6) done by the orchestrator, not in this change.

## Verification
- `cargo test -p bot --test all ge_web`
- `cargo test -p bot --test all dispatch`
- `cargo xtask gate --only check-config`
- Live (owner, after install): signed-out Chrome, send a message on provider GE: card appears, provider page filled, aipass page shown; log in, press ✅, thread opens.

## As built (drift review 2026-12-11)
- Case 2 "url does not load" is host-based only: a final host outside the GE/login hosts = `UrlInvalid`. An HTTP >= 400 page on an allowed host is not detected (no `Network` domain listener). Add one if a wrong `cid` URL on `vertexaisearch.cloud.google` turns out not to redirect.
- Live Chrome flow (provider fill, card, ✅ press, thread open) not yet run; needs install + restart.
