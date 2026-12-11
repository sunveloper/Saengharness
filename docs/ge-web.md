# ge-web

Gemini Enterprise (aipass seat) web chat as an Anvil provider. Design:
[ge-browser-transport](designs/ge-browser-transport.md). Terms exception: AGENTS.md (DOM over CDP only).

## Where
- `crates/bot/src/ge_web/route.rs`: `/ge/v1` axum routes, `Config`, `serves`, `Driver`/`Attach` seams.
- `ge_web/codec.rs`: OpenAI request to pasted text, answer to `tool_calls`. `ge_web/page.rs`, `selectors.rs`, `cdp.rs`: CDP page driver.
- Wiring: `lifecycle/wiring.rs` (merged into the memory-API app when `[saengharness] ge_web = true`).
- Taxonomy: `backend_taxonomy.rs` provider `ge_web` (`Gemini Enterprise (aipass)`, model `gemini-4-neon`). `backends.rs` `on_ge_web` (thread key = attribution only).
- Shipped: `[provider_ge_web]` (`http://127.0.0.1:8766/ge/v1`), `[profile_ge_neon]` (tier 3) in `config.example.toml`. No `[pricing_*]` (subscription).

## Why browser (decision 2026-12-10)
- Seat = Gemini Enterprise via aipass SSO = GCP Workforce Identity Federation (pool `aip-prd-citizens`, provider `aipass`, project `aip-prd-ge`).
- Official API (`discoveryengine` `streamAssist`) refused: 403 `USER_PROJECT_DENIED` (no `serviceusage.services.use`). Owner ruled out admin IAM and pay-per-use Vertex, so the web UI is the only surface ([spikes](spikes.md#gemini-enterprise-streamassist-as-an-anvil-transport-2026-12-10-closed-api-dead-for-the-aipass-seat-browser-path-built-as-ge-web)).
- Not a new backend: GE web has no agent loop or local tools, so Anvil runs the loop; GE is an Anvil provider like `grok` / `chatgpt`.
- Tools ride in text: the first turn sends the tool spec + rule "answer only with ```tool_call {name, arguments} blocks"; later turns send only new tool results / user text (the GE chat holds history). Every send (first and incremental) ends with `codec::REMINDER` (English: tool calls only as `tool_call` blocks, end the final answer with the required marker lines, reply in the user's latest language) — design [ge-direct-format](designs/ge-direct-format.md) D6.

## Setup (owner)
1. Owner sends `!ge login` in Discord (starts the bot's Chrome with CDP on the bot profile, see Owner commands; by hand instead: `keep start ge-chrome -- chrome.exe --remote-debugging-port=0 --user-data-dir=<data>/browser-profile --no-first-run --no-default-browser-check <ge url>`; it dies on a bot restart).
2. In THAT window sign in: aipass page `de.aipass.net/sign-in` -> `LINE` or `Microsoft` button (not Google, see Login constraint). Google Cloud's `Provider Sign in` page is filled by the bot from `[ge_web] provider_name` (blank = type the workforce provider name by hand).
3. `config.toml`: `[saengharness] ge_web = true`, `[ge_web] url = "<GE home URL>"`, `[ge_web] provider_name = "<pool>/<provider>"`. Edit both the installed `<exe dir>/config.toml` (read at runtime) and the repo-root `config.toml` (embedded by install), then install/restart. Check: `GET http://127.0.0.1:8766/ge/v1/models` = 200 (404 = `ge_web` still off in the running exe).
4. Dashboard: backend Anvil -> provider `Gemini Enterprise (aipass)` -> model `Gemini 4 Neon`.

## Config
- `[saengharness] ge_web` (default false).
- `[ge_web]`: `url` (GE home URL; blank = 503), `provider_name` (workforce provider typed into `auth.cloud.google` `Provider Sign in`; default `""` = skipped), `model_label` (`Gemini 4 Neon`), `answer_timeout_s` (600), `min_gap_ms` (1500), `max_result_chars` (30000).
- Profile dir = `[browser] profile_dir`, blank = `<data>/browser-profile` (same rule as `harness_turn`); `DevToolsActivePort` inside it names the CDP port.

## Route
- `GET /ge/v1/models`: one model `gemini-4-neon`.
- `POST /ge/v1/chat/completions` (stream or not). Loopback only (`api_proxy::guarded`, `lan=false`).
- One global `tokio::Mutex` = one request at a time. Page attached lazily; one Cdp error = drop page, re-attach, retry once.
- Session key = `codec::session_key`; `sent` count per key. `plan_send`: new chat = `new_chat()` + `ensure_model` + full prompt; else `ensure_model` + only new text. A failed turn resets `sent` to 0 (next request opens a new chat).
- Tool call ids `call_<turn>_<n>` (turn = answers given in that session), unique across the session.
- Repair (D4): a `tool_call` body serde rejects (e.g. `trailing characters`) whose first JSON value (`serde_json::Deserializer::into_iter`) is an object with a string `name` = that call; the rest of the block is dropped, `Parsed.repaired` = serde cause, no `error`, no retry.
- Bad `tool_call` block: send `codec::retry_prompt` once; still bad = answer text returned as content.
- Stream: one chunk (role + content and/or tool_calls), a finish chunk (`stop`/`tool_calls`), `data: [DONE]`. Usage = chars/4 estimate.
- `min_gap_ms` enforced between sends (incl. the retry).

## Errors (OpenAI body via `api_proxy::error_body`)
- blank `[ge_web] url`: 503. Bad body: 400.
- `NotLoggedIn`: 401 `Gemini Enterprise is signed out in the bot's Chrome: log in there (aipass LINE/Microsoft button) and retry`.
- `ModelMissing`: 400 listing seen models. `Timeout`: 504. Others: 502.
- Logs: INFO `op=ge_web.chat session= new_chat= sent_chars= answer_chars= tool_calls= ms=`; ERROR `op=ge_web.chat step= cause=`. Never prompt/answer text, except (D5, raw = first 2000 chars of the answer): WARN `op=ge_web.codec step=repaired|malformed cause= raw=`; ERROR `op=ge_web.chat step=retry_failed cause= raw= next=content` when the retry answer is still malformed.

## Login constraint (troubleshooting, 2026-12-10)
- Google sign-in inside a `--remote-debugging-port` Chrome: `This browser or app may not be secure`. Cause: Google refuses automated browsers (confirmed by behaviour). Fix: aipass LINE/Microsoft button.
- Login made without CDP, then relaunch with CDP: tabs restore (with `Continue where you left off`) but aipass and Google show signed out (`auth.cloud.google/select-session` lists the session as `Signed out`). Cause suspected: DBSC / cookie handling under remote debugging (unverified). Fix: log in inside the CDP Chrome with LINE. A LINE login made there survived two CDP relaunches of the same profile (2026-12-11), so the Google-path loss above does not apply to it.
- The bot Chrome started with `keep start ge-chrome` dies when the bot restarts (keep children end with their owner): after every install/restart send `!ge login`. The Chrome it launches breaks away from the bot's kill-on-close job (`CREATE_BREAKAWAY_FROM_JOB`, retried without when refused), so it survives a bot restart; the GE session survives a relaunch (LINE).
- Stale `<profile>/DevToolsActivePort` after Chrome exits: the port in it may not listen. Probe it (`curl http://127.0.0.1:<port>/json/version`) before trusting it; the route re-reads it on attach.
- Logged-out URLs: host `auth.cloud.google` (`/signin`, `/select-session`, `/submit`), `accounts.google.com`, `de.aipass.net/sign-in`. Signed in = `vertexaisearch.cloud.google`.
- `Anvil error: Agent run error: Not Found` on a new GE thread (2026-12-11, confirmed from log: `llm: stream done ms=1 outcome=error error=Not Found`): the pre-open ping hit `/ge/v1` while the route was not mounted (`[saengharness] ge_web` off in the running exe; config edited but no restart). 404 = off, 503 = blank url, 401 = signed out. Fixed by the Thread open check + in-thread mapping (design [ge-login-assist](designs/ge-login-assist.md)).
- Provider Sign in page (live probe 2026-12-11): signed-out GE url redirects to `auth.cloud.google/signin?continueUrl=<ge url>&wiffid=...`; light DOM (no shadow root), `input[name=providerName]` + `form button[type=submit]` (`Next`). Wrong name lands on `auth.cloud.google/signin/<name>`, title `Error 400 (Bad Request)!!1`; `aip-prd-citizens/aipass` lands on `de.aipass.net/sign-in`. `auth.cloud.google/signin/locations/global` opened directly = 400 too (needs the redirect's query).
- False `signed in` on `!ge login` (2026-12-11, confirmed from log): `op=ge_web.ready outcome=signed_in host=vertexaisearch.cloud.google filled=false` 1 s after `op=ge_web.login outcome=launched`, then the tab redirected to `auth.cloud.google/signin?continueUrl=...` and the provider name was never filled. Cause: `settle` took the app host for 3 polls (~1 s) as signed in; a signed-out GE url stays on the app host ~600 ms on a warm Chrome (longer on a cold launch) before its JS redirect (`/select-session`, then `/signin`). Fix: `SignedIn` needs the composer (`selectors::APP_STATE`: deep `COMPOSER` + `document.readyState == complete`, pure `control::app_tab_ready`); `LOAD_WAIT` 15 s to 25 s. Lesson: a url host is not login evidence; check page content.
- UI facts (shadow DOM, selectors, model list) are in [spikes](spikes.md) under `UI recon`; selectors live in `ge_web/selectors.rs` only.
- Answer node rule (fixed 2026-12-11, GW5): each turn has two `ucs-fast-markdown`: the prompt echo (under `ucs-conversation` > `ucs-results`, `data-turn-index=0`) and the answer (under `ucs-response-markdown`). `STATE` counts and reads only nodes with a `UCS-RESPONSE-MARKDOWN` ancestor (walks across shadow hosts); before the fix the echo satisfied `is_done` and was returned as the answer.
- Code fence rule: `innerText` drops fences (`<pre><code class="language-tool_call">` in `ucs-code-block`). The page script returns `parts [{kind:text|code, lang, text}]`; `page::join_parts` writes each code part as a fence with `lang` as info string so `codec::parse_answer` sees ```tool_call.

## Owner commands
`ge_web/control.rs` (design D5); `Commands` dispatches `!ge <sub>` to `control::command`, state installed at boot by `wiring.rs` (`control::install`: route `Api` when `ge_web` is on, profile dir, `Config`, `[browser] chrome_path`). Text via `t!`.
- `!ge login` = `control::check` (readiness) + `render_check` (`render_ready` text + `(Chrome port N)`); same texts as the Thread open check. `ge_web` off: names `[saengharness] ge_web`, `url`, `provider_name`, no launch. Blank `[ge_web] url`: says so. Chrome start/attach as below (`control::login`), then the provider fill and classification of the Thread open check (`signed in` = GE composer present on the app-host tab, not the url host). Chrome live on the profile (`DevToolsActivePort` present AND its port answers `/json/version`): never launched or killed; replies port + tab state (`signed in`/`signed out` by tab host: `vertexaisearch.cloud.google` / `selectors::LOGIN_HOSTS` / `accounts.google.com`); no GE tab: opens one with `PUT /json/new?<url>`. No live Chrome: removes a stale port file, launches `find_chrome([browser] chrome_path)` visible with `--remote-debugging-port=0 --user-data-dir=<profile> --no-first-run --no-default-browser-check <url>`, waits up to 15 s for the new port, replies port + `log in with the LINE or Microsoft button (Google is refused in this window)`.
- `!ge status`: enabled, url set/blank, Chrome port or `not running (use !ge login)`, tab state, model chip (Runtime.evaluate of `MODEL_LABEL`, only signed in and route idle; failure `?`), route `idle|busy` + known sessions. Busy = `Api::snapshot` (`try_lock`, never waits); only `/json/list` is called then.
- Other sub: usage line `!ge login | !ge status`.
- Logs: INFO `op=ge_web.login outcome=attached|launched|tab_opened port=`; WARN `op=ge_web.login step= cause=`; INFO `op=ge_web.status`.

## Thread open check
Design [ge-login-assist](designs/ge-login-assist.md) (A + E).
- Trigger: a new thread whose resolved profile runs on the ge_web provider (`JobControl::new_thread_on_ge_web` = `Backends::new_thread_on_ge_web` = `on_ge_web` of `models.backend_profile(backend, None)`). Paths: `dispatch::ge_before_open` (main-channel message, after the peak gate, before `ping_before_open`) and `explorer` `open_thread` (🚀).
- Check = `control::check(ge)`: `Off` when `[saengharness] ge_web` off or nothing installed; `UrlInvalid{url:""}` when url blank; route busy = `SignedIn` (tab untouched); else `login(ge)` (attach/launch/open tab) then poll `/json/list` every 500 ms up to 25 s (`LOAD_WAIT`). An app-host tab: CDP connect each poll, `selectors::APP_STATE` (deep `COMPOSER` query + `document.readyState`); `SignedIn` only when the composer is present and the document complete (pure `app_tab_ready(composer, complete)`); else keep polling (a signed-out redirect then lands on a sign-in tab). Deadline still on the app host with no composer = `NeedsLogin` + WARN `op=ge_web.ready step=app_no_composer`. A sign-in tab: CDP connect, wait `document.readyState == complete`, read `{href,title,form}` (`selectors::provider_state`). On `auth.cloud.google` with `input[name=providerName]` and `provider_name` set: focus+clear, `Input.insertText`, click `form button[type=submit]`, poll up to 10 s for host/title/form change. Pure `classify_ready(enabled,url,provider_name,href,title,provider_form,filled)`:
  - not enabled = `Off`; blank url or no/unknown host (incl. `chrome-error://`) = `UrlInvalid{url}`.
  - `vertexaisearch.cloud.google` = `SignedIn` (only reached after the redirect/fill; `settle` itself needs the composer).
  - `auth.cloud.google` + title contains `Error 400`, or form still there after the fill = `ProviderInvalid{name}`; otherwise `NeedsLogin`.
  - `de.aipass.net` / `accounts.google.com` = `NeedsLogin`. CDP failures = `Failed{step,cause}`.
- Outcome (`ge_web::login_card::gate`): `SignedIn` = ping + thread as before. `NeedsLogin` = card (`render_ready` + "press ✅") with button `saengharness:ge_login:done:<flow>` (✅ `Logged in`); the open is stored in `login_card::pending()` (in memory, one per channel, newest wins; restart = lost, owner resends); ⏳ stays. Other = `❌ No new thread was created: Gemini Enterprise is not ready:\n<render_ready>`, ❌ reaction, no thread.
- Press (`router/ge_login.rs`): unknown flow = card edited to `expired_text`, button disabled. Else ack, `check` again; not `SignedIn` = card text updated, button stays; `SignedIn` = take the pending open, card edited to done (button disabled), run it: dispatch = `Dispatcher::reopen(Incoming)` (wired in `lifecycle.rs` via `with_reopen`; skips the duplicate check, peak gate and GE check, then ping + thread + job as a normal open); explorer = the stored `Open::run` (ping, `card_job::open_repo_thread`, job).
- In-thread (E): `harness_turn` run on the ge_web provider maps the reply through `control::friendly_route_error`: `auth_alert` reply for provider `ge_web` or text with `route::SIGNED_OUT` (401) = `NeedsLogin`; `route::BLANK_URL` (503) = `UrlInvalid`; `Not Found` (404, route not mounted) = `Off`; only error results (`kill_job::is_error_result`). Reply = `⚠️ <render_ready>\nSend \`!ge login\` to check and fix it`. Also applies to the pre-open ping.
- Logs: INFO `op=ge_web.ready outcome= host= filled=`, `op=ge_web.ready step=provider_filled provider=`, `op=ge_web.ready step=app_connect|app_eval cause= next=poll`; WARN `op=ge_web.ready step= cause=`, `op=ge_web.ready step=app_no_composer outcome=needs_login`; INFO/WARN `op=ge_web.open_check channel= outcome=held|refused flow=`; ERROR `op=ge_web.open_check ... next="open refused"` (card send failed); WARN `op=ge_web.turn raw=` (mapped turn error). Never page text, cookies or tokens.

## Tests
`cargo test -p bot --test all ge_web` (`tests/ge_web_route.rs` uses a fake `Driver`; no browser; `ge_web_control.rs` plan/classify/render/snapshot, `app_tab_ready`, `classify_ready`/`render_ready`/route-error mapper, `Config` `provider_name`, never starts Chrome); `cargo test -p bot --test all dispatch` (`ge_web_control::dispatch_*`: custom id round trip, pending put/take, `gate_on` hold/refuse; `commands::dispatch_refuses_a_ge_web_thread_when_ge_web_is_off`), `backend_taxonomy`.

## Open items
- Usage numbers are estimates; no rate-limit bar.
- Live check GW5 (2026-12-11, exe of `585e1fa`):
  - `/ge/v1/chat/completions` with one `write_file` tool: `finish_reason: tool_calls`, correct
    name and arguments, 41-46 s (new chat + model pick + answer). Same session with the tool
    result appended: `new_chat=false`, `sent_chars=91` (only the new message), plain text answer,
    29 s.
  - Anvil (`saengharness harness run --model gemini-4-neon`, `SAENGHARNESS_LLM_BASE_URL` = the
    route) in a temp dir appended a line to `notes.txt`: 2 tool calls (`read_files`,
    `str_replace`), exit 0, 77 s. Run directly, not through a Discord thread.
  - Tool-call format compliance: 3 of 3 answers that needed a tool used the ```tool_call fence.
  - Client abort mid-answer (curl `-m 6`): the request future is dropped, no `turn done` line,
    the lock is released; the next request opened a new chat and answered normally. Whatever GE
    was still generating in the old chat is left there.
  - Stop button while generating: still not seen in the DOM; done detection (answer node count
    up, mic back, text stable) worked on every call.
- Harness side note: an Anvil turn whose cwd is not a git repo logs ERROR `write ledger: path not
  in a repo` per write (harness `write_ledger`), which reaches the error webhook. Not ge_web
  specific.
