# api-proxy — what the five OpenAI-compatible proxies share

`crates/bot/src/api_proxy/` + `lan::loopback_guard`. Used by [cc-api](cc-api.md),
[claude-api](claude-api.md), [chatgpt](chatgpt.md), [grok](grok.md),
[opencode-api](opencode-api.md). ROADMAP §5.7 (2026-11-23). The agy-api relay left with the
Gemini retirement (2026-12-02, [agy-api](agy-api.md#agy-api--retired-record)).

## Pieces

- `api_proxy::error_body(status, message, kind)` — `{"error":{"message","type"}}`. cc-api /
  claude-api wrap it as `error_body(message, kind)` with 400.
- `api_proxy::guarded(router, ProxyGuard)` — adds `lan::loopback_guard` + `DefaultBodyLimit`
  (`cc_api::MAX_BODY_BYTES`, 128 MB) to every proxy's routes.
- `lan::loopback_guard` + `lan::ProxyGuard{port, lan, message, op}` — Host check (DNS rebinding):
  `lan=false` = `127.0.0.1:<port>` / `localhost:<port>` only (`lan::loopback_host`); `lan=true` =
  also a `LanPeer`'s IP literal (`lan::host_ok`). Reject = 403 `{"error":{"message":<message>,"type":"forbidden"}}`
  + WARN `op=<proxy>.guard host= port= lan= path= api-proxy: refused an unknown host`.
- `api_proxy::serves(base_url, bot_url, prefix)` — each proxy's `serves` passes its prefix.
- `api_proxy::uuid_v4`, `random_bytes` (cc-api identity, agy-api request ids / signatures).
- `api_proxy::clamp_effort(model, effort, top, capped, down)` + `listed` — agy/grok
  (`xhigh`→`high` on `NO_XHIGH`), chatgpt (`ultra`→`max` on `NO_ULTRA`).
- `api_proxy::openai::{chunk, usage, completion, now_secs}` — OpenAI shapes; key order is wire
  (`preserve_order`). Provider `*/stream.rs` add their own `*_details` / agy's in-choice usage.
- `api_proxy::oauth::{Creds, fresh, REFRESH_LEAD_MS (5 min), parse_refresh, now_ms, replace_file}`
  — cc/agy re-export `Creds`/`parse_refresh`; chatgpt/grok use `fresh` + `replace_file`
  (their `Creds` carry issuer/client/id_token, their `parse_refresh` differs: kept).
- `api_proxy::testkit::{serve_on, serve}` (cfg(test)) — loopback server rigs.

## Relay

`api_proxy::relay_sse(chunks, idle, op, relay, fallback_status)` spawns the loop: `next_chunk`
(idle cut, `cc_api::UPSTREAM_IDLE` 300 s) → `Relay::feed` frames → `Relay::finish`. A broken or idle
stream sends one `data: {"error":{"message":"upstream: <err>","type":"upstream_error"}}` +
WARN `op=<proxy>.chat finish=<bool> api-proxy: upstream stream broke`. Per-proxy rules (pinned by
`api_proxy::relay::tests` + each proxy's own stream tests):

| Relay | Proxies | Untranslatable event | End | After a break |
|---|---|---|---|---|
| `relay::Events` | cc-api, claude-api, chatgpt-api | `PING` keepalive | `[DONE]` | `[DONE]` |
| `relay::Passthrough` | grok-api, opencode-api | bytes forwarded as-is | upstream's own | nothing |

## Left per provider (why)

- OAuth refresh HTTP call + token-file shape (`*/token.rs` read/merge): four different files
  (`.credentials.json`, agy token/keyring, codex `auth.json` with JWT exp, grok `auth.json` with
  OIDC discovery); only the pieces above are common.
- `SseParser`: cc's (named events → JSON) vs agy's (data-only strings); agy keeps its own.
- One-shot (non-stream) answers: each proxy differs (translate, collect stream, pass bytes).
  grok-api's media routes (`grok_api::media`) are plain HTTP passthrough, no `relay_sse`; they
  share the chat route's `grok_api::with_login` (refresh + one 401 retry) and `refusal`.
- `kanban_api` / `lounge` / `memory_api` guards: also check Origin, a secret and content type;
  only `memory_api` now reuses `lan::loopback_host`.
- chatgpt/grok `oauth::Creds` + `parse_refresh`: issuer/client/id_token and JWT exp differ per
  provider.
- harness `session_tools::uuid_v4`: other crate, has a no-randomness fallback.
- Per-proxy test rigs: stub upstreams differ; only `testkit::serve*` is shared (used by `lan`
  tests).

## Open

- Smoke S11.232 (grok-api `Passthrough` on the real xAI upstream) unticked: the Grok account is
  out of credits (HTTP 402). Rerun once it has credit:
  `cargo test --test all smoke_api_proxy::the_grok_passthrough -- --ignored --nocapture`.

## Tests

- Unit: `cargo test -p bot --lib api_proxy:: lan::` (relay keepalive/stop, guard accept/reject,
  openai builders, uuid, clamp, oauth).
- Smoke S11.229: `cargo test --test all smoke_api_proxy:: -- --ignored --nocapture` — real
  opencode-api passthrough before real DeepSeek + claude-api Events relay before a local stub,
  over loopback HTTP; 403 body on a foreign Host.
- Smoke S11.230 (same file, one real turn each): cc-api and chatgpt-api `Events` relays send
  `event: ping` keepalives and end `[DONE]`; agy-api sends no ping, a `finish_reason: stop`
  chunk, then `[DONE]`. S11.232: grok-api `Passthrough`, upstream's own `[DONE]`, no ping of ours.
