# ge-web

Gemini Enterprise (aipass seat) web chat as an Anvil provider. Design:
[ge-browser-transport](designs/ge-browser-transport.md). Terms exception: AGENTS.md (DOM over CDP only).

## Where
- `crates/bot/src/ge_web/route.rs`: `/ge/v1` axum routes, `Config`, `serves`, `Driver`/`Attach` seams.
- `ge_web/codec.rs`: OpenAI request to pasted text, answer to `tool_calls`. `ge_web/page.rs`, `selectors.rs`, `cdp.rs`: CDP page driver.
- Wiring: `lifecycle/wiring.rs` (merged into the memory-API app when `[saengharness] ge_web = true`).
- Taxonomy: `backend_taxonomy.rs` provider `ge_web` (`Gemini Enterprise (aipass)`, model `gemini-4-neon`). `backends.rs` `on_ge_web` (thread key = attribution only).
- Shipped: `[provider_ge_web]` (`http://127.0.0.1:8766/ge/v1`), `[profile_ge_neon]` (tier 3) in `config.example.toml`. No `[pricing_*]` (subscription).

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

## Login constraint
Google sign-in in a CDP Chrome fails (`This browser or app may not be secure`); a login made without CDP does not survive. Log in INSIDE the bot's CDP Chrome with the aipass LINE/Microsoft button and keep it running; any Chrome restart = log in again ([spikes](spikes.md), 2026-12-10).

## Tests
`cargo test -p bot --test all ge_web` (`tests/ge_web_route.rs` uses a fake `Driver`; no browser), `backend_taxonomy`.

## Open items
- `!ge login|status` owner commands (design D5) not built.
- Usage numbers are estimates; no rate-limit bar.
- Tool-call format compliance of the model unmeasured live.
