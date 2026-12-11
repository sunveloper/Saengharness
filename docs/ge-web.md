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
- Tools ride in text: the first turn sends the tool spec + rule "answer only with ```tool_call {name, arguments} blocks"; later turns send only new tool results / user text (the GE chat holds history).

## Setup (owner)
1. Start the bot's own Chrome with CDP on the bot profile (`[browser] own_chrome` does it on a browser turn; by hand: `keep start ge-chrome -- chrome.exe --remote-debugging-port=0 --user-data-dir=<data>/browser-profile --no-first-run --no-default-browser-check <ge url>`).
2. In THAT window sign in: aipass page `de.aipass.net/sign-in` -> `LINE` or `Microsoft` button (not Google, see Login constraint). If Google Cloud asks for a provider name: `aip-prd-citizens/aipass`.
3. `config.toml`: `[saengharness] ge_web = true`, `[ge_web] url = "<GE home URL>"`. Edit both the installed `<exe dir>/config.toml` (read at runtime) and the repo-root `config.toml` (embedded by install), then install/restart. Check: `GET http://127.0.0.1:8766/ge/v1/models` = 200 (404 = `ge_web` still off in the running exe).
4. Dashboard: backend Anvil -> provider `Gemini Enterprise (aipass)` -> model `Gemini 4 Neon`.

## Config
- `[saengharness] ge_web` (default false).
- `[ge_web]`: `url` (GE home URL; blank = 503), `model_label` (`Gemini 4 Neon`), `answer_timeout_s` (600), `min_gap_ms` (1500), `max_result_chars` (30000).
- Profile dir = `[browser] profile_dir`, blank = `<data>/browser-profile` (same rule as `harness_turn`); `DevToolsActivePort` inside it names the CDP port.

## Route
- `GET /ge/v1/models`: one model `gemini-4-neon`.
- `POST /ge/v1/chat/completions` (stream or not). Loopback only (`api_proxy::guarded`, `lan=false`).
- One global `tokio::Mutex` = one request at a time. Page attached lazily; one Cdp error = drop page, re-attach, retry once.
- Session key = `codec::session_key`; `sent` count per key. `plan_send`: new chat = `new_chat()` + `ensure_model` + full prompt; else `ensure_model` + only new text. A failed turn resets `sent` to 0 (next request opens a new chat).
- Tool call ids `call_<turn>_<n>` (turn = answers given in that session), unique across the session.
- Bad `tool_call` block: send `codec::retry_prompt` once; still bad = answer text returned as content.
- Stream: one chunk (role + content and/or tool_calls), a finish chunk (`stop`/`tool_calls`), `data: [DONE]`. Usage = chars/4 estimate.
- `min_gap_ms` enforced between sends (incl. the retry).

## Errors (OpenAI body via `api_proxy::error_body`)
- blank `[ge_web] url`: 503. Bad body: 400.
- `NotLoggedIn`: 401 `Gemini Enterprise is signed out in the bot's Chrome: log in there (aipass LINE/Microsoft button) and retry`.
- `ModelMissing`: 400 listing seen models. `Timeout`: 504. Others: 502.
- Logs: INFO `op=ge_web.chat session= new_chat= sent_chars= answer_chars= tool_calls= ms=`; ERROR `op=ge_web.chat step= cause=`. Never prompt/answer text.

## Login constraint (troubleshooting, 2026-12-10)
- Google sign-in inside a `--remote-debugging-port` Chrome: `This browser or app may not be secure`. Cause: Google refuses automated browsers (confirmed by behaviour). Fix: aipass LINE/Microsoft button.
- Login made without CDP, then relaunch with CDP: tabs restore (with `Continue where you left off`) but aipass and Google show signed out (`auth.cloud.google/select-session` lists the session as `Signed out`). Cause suspected: DBSC / cookie handling under remote debugging (unverified). Fix: log in inside the CDP Chrome with LINE. A LINE login made there survived two CDP relaunches of the same profile (2026-12-11), so the Google-path loss above does not apply to it.
- The bot Chrome started with `keep start ge-chrome` dies when the bot restarts (keep children end with their owner): relaunch it with the Setup step 1 command after every install/restart until `!ge login` exists; the GE session survives (LINE).
- Stale `<profile>/DevToolsActivePort` after Chrome exits: the port in it may not listen. Probe it (`curl http://127.0.0.1:<port>/json/version`) before trusting it; the route re-reads it on attach.
- Logged-out URLs: host `auth.cloud.google` (`/signin`, `/select-session`, `/submit`), `accounts.google.com`, `de.aipass.net/sign-in`. Signed in = `vertexaisearch.cloud.google`.
- UI facts (shadow DOM, selectors, model list) are in [spikes](spikes.md) under `UI recon`; selectors live in `ge_web/selectors.rs` only.
- Answer node rule (fixed 2026-12-11, GW5): each turn has two `ucs-fast-markdown`: the prompt echo (under `ucs-conversation` > `ucs-results`, `data-turn-index=0`) and the answer (under `ucs-response-markdown`). `STATE` counts and reads only nodes with a `UCS-RESPONSE-MARKDOWN` ancestor (walks across shadow hosts); before the fix the echo satisfied `is_done` and was returned as the answer.
- Code fence rule: `innerText` drops fences (`<pre><code class="language-tool_call">` in `ucs-code-block`). The page script returns `parts [{kind:text|code, lang, text}]`; `page::join_parts` writes each code part as a fence with `lang` as info string so `codec::parse_answer` sees ```tool_call.

## Tests
`cargo test -p bot --test all ge_web` (`tests/ge_web_route.rs` uses a fake `Driver`; no browser), `backend_taxonomy`.

## Open items
- `!ge login|status` owner commands (design D5) not built.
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
