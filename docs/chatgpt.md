# chatgpt — the Codex CLI's ChatGPT subscription behind a local OpenAI-compatible API

The Codex CLI as its own backend (`!codex` / `!chatgpt`, `codex app-server`) is [codex-cli](codex-cli.md).

`ChatGPT (Subscription)` is Anvil provider `chatgpt` (`[provider_chatgpt]`, display name in
[dashboard](dashboard.md#backend-taxonomy)). `bot::chatgpt_api` serves
`POST /chatgpt/v1/chat/completions` (streaming and one-shot), `GET /chatgpt/v1/models` and
`GET /chatgpt/v1/usage` on the memory-API socket (`SAENGHARNESS_LOUNGE_PORT`, [memory-api](memory-api.md)),
translates each call to the **Codex Responses API** `https://chatgpt.com/backend-api/codex/responses`
and back, spending the **Codex CLI's ChatGPT login** (`~/.codex/auth.json`). Owner 2026-11-19,
modelled on [grok](grok.md) (bot owns route + refresh) and [cc-api](cc-api.md) (translation);
wire facts from the reference client `open-sse/executors/codex.ts` + live probes.

**Risk, accepted by the owner:** OpenAI expects this endpoint's traffic from the Codex CLI; sending
the CLI's login and identity headers from another client may break any day (a new required header, a
version floor) or get the account limited. Enabled by default; `[saengharness] chatgpt_api = false`
turns the routes off.

## The wire contract (measured 2026-11-19 CLI 0.170.0; sticky routing + WS 2026-12-09 CLI 0.174.0, plan `plus`)

- **Primary transport (WebSocket, `chatgpt_api::ws`):** when the request carries a thread key
  (`session_uuid` present) and `ws_enabled` is true, connects to
  `wss://chatgpt.com/backend-api/codex/responses` with `OpenAI-Beta: responses_websockets=2026-02-06`,
  `session_id` (UUIDv5), `x-codex-turn-state` (when cached for the turn), and the CLI identity
  headers. Idle sockets are pooled per `(session_uuid, account_id)` (`WsPool`, cap 32, 300 s idle
  TTL; checked out before I/O and returned only on `response.completed`). Request frames are
  `{"type": "response.create", ...}` with `store: false` and no `stream` field; when `model`,
  `instructions`, `tools` match and the socket's recorded history is a strict prefix of the incoming
  `input`, the frame sends `previous_response_id` + delta `input` only (`incremental=true`),
  resetting automatically to a full frame on compaction/rewrite or pre-`response.created` errors
  (e.g. `previous_response_not_found`). Captures `x-codex-turn-state` from handshake headers and
  `codex.response.metadata.headers`, and `primary_used_pct` from `codex.rate_limits`. Any pre-output
  WS upgrade/connect/framing error falls back transparently to HTTP/2 SSE (`401` refreshes once
  first). Bare turns without a thread key go straight to HTTP/2 SSE.
- **HTTP/2 SSE fallback (`chatgpt_api::http_client`):** `reqwest::Client` with 90 s
  `pool_idle_timeout` + 30 s `http2_keep_alive_interval` (`http2_keep_alive_while_idle(true)`).
- Headers (`chatgpt_api::upstream_headers` / `chat_headers`): `Authorization: Bearer <tokens.access_token>`,
  `chatgpt-account-id: <tokens.account_id>`, `originator: codex_cli_rs`,
  `version: <[saengharness] chatgpt_client_version>`,
  `User-Agent: codex_cli_rs/<version> (<os>; <arch>)`, `Accept: text/event-stream` (HTTP), plus
  sticky-routing `session_id: <uuidv5>` and per-turn `x-codex-turn-state: <opaque>` on chat calls.
- **Session & sub-agent isolation (owner 2026-12-09):** `harness::run::client_config` attaches
  loopback-only `x-saengharness-agent` (`main`, or the child's `SAENGHARNESS_AGENT_NAME` set by
  `harness::tools::agents::spawn`) and per-run random `x-saengharness-turn` ONLY when `base_url` is
  loopback (`127.0.0.1` / `localhost` / `[::1]`) AND `API_KEY_ENV` starts with
  `saengharness-thread-`. `Authorization` stays untouched (`cc_api::thread_of` unaffected) and
  `x-saengharness-*` are never forwarded upstream. `chatgpt_api::session_uuid(thread, agent)`
  derives a deterministic RFC 4122 UUIDv5 used as both `session_id` header and `prompt_cache_key`.
  `TurnStateCache` (cap 256, 30 min TTL) holds `x-codex-turn-state` first-write-only per
  `(session_uuid, turn_id, account_id)`, clearing on a new turn or changed account (with
  `last_is_user` boundary fallback when `x-saengharness-turn` is absent).
- Body (`chatgpt_api::request::build_with_reasoning`): `model`, `instructions` (every
  system/developer message joined; never empty — `DEFAULT_INSTRUCTIONS` when none), `input` items
  (`message` user with `input_text`/`input_image`, `message` assistant with `output_text`,
  replayed `reasoning` `{type,id?,summary,encrypted_content}` before `function_call`,
  `function_call` {`call_id`,`name`,`arguments`}, `function_call_output` {`call_id`,`output`}),
  `tools` flat `{type:function,name,description,parameters,strict:false}`, `tool_choice`
  (`{type:function,name}` flat), `parallel_tool_calls`, `reasoning: {effort, summary: "auto"}` +
  `include: ["reasoning.encrypted_content"]` when effort is set, `store: false`, `stream: true` on
  HTTP only, `prompt_cache_key` = `session_uuid`.
- **Encrypted reasoning replay:** `stream::Translator` captures `response.output_item.done`
  `reasoning` items (with non-empty `encrypted_content`) paired with their following
  `function_call` `call_id` into `ReasoningCache` (bounded FIFO 2048 entries, keyed by
  `(session_uuid, account_id, call_id)`), persisted synchronously before `[DONE]` and replayed on
  subsequent HTTP/2 or full WS frames to prevent per-step re-reasoning.
- Dropped: `max_tokens`, `temperature`, `stream_options`.
- Answer: SSE / WS `response.created`, `response.output_item.added` (a `function_call` opens a tool
  call), `response.output_text.delta`, `response.function_call_arguments.delta`,
  `response.reasoning_summary_text.delta`, `response.output_item.done` (captures reasoning +
  canonical output items), `response.completed` (with `usage.input_tokens` / `output_tokens` /
  `input_tokens_details.cached_tokens` / `output_tokens_details.reasoning_tokens`),
  `response.failed`, plus `codex.response.metadata`, `codex.rate_limits`, `in_progress`,
  `content_part.*`, `metadata`. `chatgpt_api::stream::Translator` maps them to OpenAI chunks; an
  event with nothing to map goes out as `api_proxy::PING` (keepalive for the harness idle guard;
  `api_proxy::relay::Events`, [api-proxy](api-proxy.md#relay)). A one-shot caller is answered from
  the collected stream (`collected` / `ws::finish_turn`).
- Effort `ultra` on `gpt-6-luna` / `gpt-5.6-luna` answers
  `400 Invalid value: 'ultra'. Supported values are: 'none', 'minimal', 'low', 'medium', 'high', 'xhigh', and 'max'.`
- Usage counters: `stream::usage_of` forwards `input_tokens_details.cached_tokens` as
  `prompt_tokens_details.cached_tokens` and `cache_write_tokens` as
  `prompt_tokens_details.cache_creation_tokens` (the key `CallUsage::read` bills as a cache write);
  the TTL split `cache_write_tokens_details.ttl_{30m,12h}_tokens` rides along as
  `cache_write_ttl_{30m,12h}_tokens` and logs INFO `op=chatgpt_api.cache_write`. The bot has no
  30 m/12 h bucket, so a write lands in `turn_usage.cache_write_5m` ([token-usage](token-usage.md)).
- Telemetry: `op=chatgpt_api.chat` logs `transport=ws|http`, `reused`, `incremental`, `agent`,
  `session_uuid`, `turn_state_sent`, `turn_state_saved`, and `primary_used_pct` (from HTTP
  `x-codex-primary-used-percent` or WS `codex.rate_limits`; the Discord bars still come from
  `/wham/usage`).

## Models and efforts

| profile | model | name | window | efforts |
|---|---|---|---|---|
| `chatgpt` (default) | `gpt-6.2-sol` | GPT-6.2-Sol | 256000 | low..max, ultra |
| `chatgpt62astra` | `gpt-6.2-astra` | GPT-6.2-Astra | 256000 | low..max, ultra |
| `chatgpt61terra` | `gpt-6.1-terra` | GPT-6.1 Terra | 256000 | low..max, ultra |
| `chatgpt61sol` | `gpt-6.1-sol` | GPT-6.1-Sol | 256000 | low..max, ultra |
| `chatgpt6astra` | `gpt-6-astra` | GPT-6-Astra | 256000 | low..max, ultra |
| `chatgpt6sol` | `gpt-6-sol` | GPT-6-Sol | 256000 | low..max, ultra |
| `chatgpt6luna` | `gpt-6-luna` | GPT-6-Luna | 256000 | low..max (ultra sent as max) |
| `chatgpt56sol` | `gpt-5.6-sol` | GPT-5.6-Sol | 256000 | low..max, ultra |
| `chatgpt56terra` | `gpt-5.6-terra` | GPT-5.6-Terra | 256000 | low..max, ultra |
| `chatgpt56luna` | `gpt-5.6-luna` | GPT-5.6-Luna | 256000 | low..max (ultra sent as max) |

- Window: every shipped profile `context_tokens = 256000` (owner 2026-11-19 cap); upstream's own
  window (`chatgpt_api::context_window`, reported by `/models`) is 500000 for GPT-6.2-Sol,
  GPT-6.1 Terra, GPT-6.1-Sol and 272000 for the rest.
- Source: `~/.codex/models_cache.json` (`slug`, `display_name`, `context_window`,
  `supported_reasoning_levels`); hidden models (`gpt-reserve`, `codex-auto-review`) left out.
- Taxonomy order (`backend_taxonomy::ANVIL_PROVIDERS`, after `grok`): the owner's list above.
  Every shipped profile `effort = "medium"` (owner default).
- `[provider_chatgpt] efforts = "low,medium,high,xhigh,max,ultra"`. `ultra` is a new shared
  `backend_taxonomy::EFFORTS` entry (label `Ultra`) and `claude::profile::EFFORT_LABELS` (⚫,
  description); `xhigh` keeps the shared label **Extra** (owner gate 2026-11-19).
- Clamp: `chatgpt_api::clamp_effort` (`NO_ULTRA`), INFO `op=chatgpt_api.effort ... chatgpt-api: effort clamped`.
- Pricing: subscription, no `[pricing_*]` section.

## Permissions: Full Access (owner 2026-11-19)

The owner asked for "Full Access" as the default. It is the Codex CLI's own approval preset
(`~/.codex/config.toml` `sandbox_mode = "danger-full-access"`, `approval_policy = "never"`), which
steers only the CLI's own tool runs; the Responses API this route calls has no permission field.
Anvil runs its own tools with no approval prompt and no sandbox (only a `read_only` sub-agent
loses `write_file` / `str_replace`, `crates/harness/src/tools/mod.rs`), so a ChatGPT
(Subscription) thread already runs with full access; nothing to configure.

## Credential: `auth.json` and refresh

- Path: `<CODEX_HOME>/auth.json` when env `CODEX_HOME` is set, else `~/.codex/auth.json`
  (`chatgpt_api::auth_path`).
- Shape (`chatgpt_api::token::parse`): `auth_mode` `chatgpt`, `OPENAI_API_KEY` null, `tokens`
  {`id_token`, `access_token` (JWT, `exp` ~10 days after issue), `refresh_token`, `account_id`,
  `oauth_provenance` {`issuer` `https://auth.openai.com`, `client_id`}, `login_owner_id`},
  `last_refresh`. No `access_token` = 401 `run codex login` (an API-key-only login has none).
- Expiry = the access token's JWT `exp` (no expiry field in the file). Refresh when within 5 min
  (`token::fresh`) or upstream answers 401 (once per call): `POST <issuer>/oauth/token` form
  `grant_type=refresh_token&refresh_token=..&client_id=..&scope=openid profile email offline_access`.
- OpenAI rotates refresh tokens (single-use, `refresh_token_reused` when replayed): one
  `tokio::sync::Mutex` per process, the file re-read under it first (the CLI may have refreshed).
- Write-back (`token::write`): replace `tokens.access_token`, `refresh_token`, `id_token` (when
  returned) and `last_refresh`, keep every other field in order, temp file + rename.
- Logs: `op=chatgpt_api.refresh outcome=ok|failed reason=..`, `op=chatgpt_api.chat` (`turn opened
  ms=`, `upstream refused the turn status= body=`), never a token (added to the global redactor).

## Enable

```toml
[saengharness]
chatgpt_api = true                  # false = do not serve /chatgpt/v1
chatgpt_client_version = "0.170.0"  # version + User-Agent; raise it when upstream asks
lounge_port = 8766                  # MUST be pinned, as for cc-api

[provider_chatgpt]
name = "ChatGPT (Subscription)"
base_url = "http://127.0.0.1:8766/chatgpt/v1"
api_key = ""                        # ignored: the Codex CLI login is the credential
efforts = "low,medium,high,xhigh,max,ultra"
```

Log in once with the Codex CLI (`codex login`, ChatGPT account) on the bot's Windows account.
Startup repair adds the keys and sections to an older `config.toml`.

## Routes

| Route | Notes |
|---|---|
| `POST /chatgpt/v1/chat/completions` | OpenAI body in, translated both ways. 400 bad body / no `model` / no `messages`; 401 no login or refresh failed; 502 `upstream_error` when unreachable, a stream breaks, a one-shot stream ends without a response or answers `response.failed`; otherwise upstream's status with `{"error": {"message", "type": "api_error"}}` and its `retry-after`. Stream idle 300 s (`cc_api::UPSTREAM_IDLE`), one-shot 600 s. |
| `GET /chatgpt/v1/models` | The taxonomy's ChatGPT models with `name`, `context_window`, `reasoning_efforts`. |
| `GET /chatgpt/v1/usage` | Upstream `GET /backend-api/wham/usage` with the login (same refresh + 401 retry), passed through. Timeout 5 s. |

Guard: `Host` must be `127.0.0.1:<port>` / `localhost:<port>`, else 403. Thread key: a harness turn
on this provider sends `saengharness-thread-<id>` (`Backends::on_chatgpt_api` in `on_own_api`; the
pre-open ping sends none) plus loopback `x-saengharness-agent` / `x-saengharness-turn`; the route
derives UUIDv5 `session_uuid(thread, agent)` as both `session_id` header and `prompt_cache_key`,
and logs the thread key as `thread`.

## Usage bars (owner 2026-11-19)

- A ChatGPT (Subscription) thread's ⏳ progress card and summary card draw `⏳ 5h` and `📅 7d`, each
  with `· ↻ <left>`.
- Source: `wham/usage` (recorded, redacted: `tests/fixtures/chatgpt_wham_usage.json`):
  `rate_limit.primary_window` / `secondary_window` `used_percent` (rounded, clamped 0..=100), named
  by `limit_window_seconds` (18000 -> 5h, 604800 -> 7d), reset = `reset_at` (unix s)
  (`chatgpt_api::parse_usage`). No window with a percent = `Err`, no bar.
- Path: `Backends::chatgpt_limits` (only when `on_chatgpt_api`) -> `chatgpt_api::fetch_limits` ->
  bot route `/chatgpt/v1/usage`; cached 60 s (field `chatgpt_limits`). One resolver for both cards:
  `card_meter` (after `grok_limits`) and `usage_limits`.
- Failure: INFO `op=chatgpt_usage.fetch url=.. reason=..` and no bar; the turn is untouched.

## Verification

- `cargo test -p bot --lib chatgpt_api` (38): auth.json parse (account, issuer, client, JWT `exp`),
  missing / API-key-only file, `CODEX_HOME`, 5-min rule, refresh form, refresh answer with and
  without rotation, write-back keeping every field; request translation (system hoist, images,
  calls + results, tools, tool_choice, Luna `ultra`->`max`, `include: ["reasoning.encrypted_content"]`,
  reasoning replay); stream translation (text, reasoning, tool calls, usage, `length`, failed,
  encrypted reasoning + canonical output capture); WS framing (`ws_url`, append-only
  `previous_response_id` delta vs compaction/change reset, metadata/rate-limit extraction); route
  tests on stub HTTP + WS backends: headers, UUIDv5 `session_id` + `prompt_cache_key`, first-write-only
  `x-codex-turn-state` per turn & sub-agent isolation, user-role fallback + account isolation,
  streamed reasoning capture & replay, WS connection reuse + incremental delta + WS-captured
  `x-codex-turn-state` & reasoning carryover into HTTP fallback, stale `previous_response_id`
  recovery, one-shot WS collect, two concurrent turns on an expired login = one refresh written
  back, 401 refresh + retry, 429 + retry-after, 400/401/403/502, `/models`, `/usage` -> bars.
- `cargo test -p harness --lib run::tests` (7) + `cargo test -p harness --test all providers::` (9):
  loopback-only `x-saengharness-agent` / `x-saengharness-turn` attachment for `saengharness-thread-*`
  proxies only (no leak to external hosts or local `llama.cpp`).
- `test:bot/backends::harness_chatgpt_turn_sends_the_thread_key_and_the_ping_none`,
  `test:bot/backends::a_chatgpt_thread_draws_the_5h_and_7d_bars_with_their_resets_on_both_cards`.
- Smoke S11.194 / S11.195 (`tests/smoke_chatgpt.rs`, live `#[ignore]`, needs a Codex CLI login):
  a real `saengharness harness run` `Ping` on every shipped profile at `medium` (owner gate: 10 models,
  medium only), and the real `/usage` read. Run 2026-11-19: 10/10 exit 0 with an answer,
  2.4-4.8 s each, 33.9 s total; usage 5h 5 % / 7d 1 % with both resets. Rerun after the
  256000 cap: 10/10, 32.1 s; S11.195 posts the summary card `⏳ 5h ▰▱▱▱▱▱▱▱▱▱ 9% · ↻ 3 ชม. 34 นาที`
  + `📅 7d ▰▱▱▱▱▱▱▱▱▱ 1% · ↻ 6 วัน 22 ชม.` to the Discord test channel and reads it back.
- Probes (2026-11-19, throwaway `spikes/`): `ultra` on Luna = 400; tool-call event sequence;
  replayed call + output accepted; `prompt_cache_key` accepted.
- Smoke S11.198 `the_real_cache_counters_reach_the_usage_marker` (live, 2 turns): the backend's own
  counters arrive in `SAENGHARNESS_USAGE` (what `turn_usage` bills). Run 2026-11-20: green in 7.5 s
  (`Ping` at `low`, 4.8 s + 2.7 s), `input 14862 / 14876`, `cache_hit 0 / 0`, `cache_write 0 / 0`.
- Live smoke `smoke_chatgpt::multi_step_tool_loop_hits_prompt_cache_over_ws_and_http_fallback`
  (2026-12-09, `gpt-6.2-sol`, ~20k input, 4-step tool loop): green in 18.1 s — **WS primary**
  (`medium`) step 1..4: `0.0% / 91.3% / 91.0% / 92.2%` (1.55-1.83 s on steps 2-4); **HTTP/2 sticky
  fallback** (`high`, with reasoning replay) step 1..4: `0.0% / 91.3% / 91.0% / 92.2%` (1.16-1.96 s
  on steps 2-4).

## Files

- `crates/bot/src/chatgpt_api/mod.rs` — config, routes, guard, effort clamp, UUIDv5 `session_uuid`,
  `http_client`, headers, `TurnStateCache`, `ReasoningCache`, token cache, refresh lock, 401 retry,
  WS->HTTP orchestration, stream / collect, usage parse.
- `crates/bot/src/chatgpt_api/ws.rs` — pooled persistent WebSocket primary (`WsPool`),
  `previous_response_id` delta framing (`build_frame`), metadata/rate-limit extraction, HTTP fallback.
- `crates/bot/src/chatgpt_api/token.rs` — auth.json read, JWT expiry, refresh form, write-back.
- `crates/bot/src/chatgpt_api/request.rs` — chat-completions -> Responses body (`include` +
  reasoning replay + WS payload).
- `crates/bot/src/chatgpt_api/stream.rs` — Responses SSE/WS -> OpenAI chunks / completion +
  encrypted reasoning and canonical output capture.
- `crates/harness/src/run.rs` — loopback-only `x-saengharness-agent` and `x-saengharness-turn`
  headers for bot thread proxies.
- `crates/harness/src/tools/agents.rs` — `SAENGHARNESS_AGENT_NAME` env on spawned sub-agents.
- `crates/bot/src/backends.rs` — `on_chatgpt_api` (thread key), `chatgpt_limits` (5h/7d bars).
- `crates/bot/src/lifecycle/wiring.rs` — serves the routes with `chatgpt_api::http_client()`.
- `crates/bot/src/backend_taxonomy.rs` — the provider's name, order, models; `ultra` effort label.
- `config.example.toml` — `[saengharness] chatgpt_api`, `chatgpt_client_version`,
  `[provider_chatgpt]`, `[profile_chatgpt*]`.
- `tests/smoke_chatgpt.rs` — live smokes (profiles, `/usage`, usage counters, multi-step WS+HTTP cache).
