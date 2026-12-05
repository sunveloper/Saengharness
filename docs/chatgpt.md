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

## The wire contract (measured 2026-11-19, CLI 0.170.0, plan `plus`)

- Headers: `Authorization: Bearer <tokens.access_token>`, `chatgpt-account-id: <tokens.account_id>`,
  `originator: codex_cli_rs`, `version: <[saengharness] chatgpt_client_version>`,
  `User-Agent: codex_cli_rs/<version> (<os>; <arch>)`, `Accept: text/event-stream`
  (`chatgpt_api::upstream_headers`).
- Body (`chatgpt_api::request::build`): `model`, `instructions` (every system/developer message
  joined; never empty — `DEFAULT_INSTRUCTIONS` when none), `input` items (`message` user with
  `input_text`/`input_image`, `message` assistant with `output_text`, `function_call`
  {`call_id`,`name`,`arguments`}, `function_call_output` {`call_id`,`output`}), `tools` flat
  `{type:function,name,description,parameters,strict:false}`, `tool_choice` (`{type:function,name}`
  flat), `parallel_tool_calls`, `reasoning: {effort, summary: "auto"}`, `store: false`,
  `stream: true` always, `prompt_cache_key` = the thread key.
- Dropped: `max_tokens`, `temperature`, `stream_options`, reasoning history (upstream returns
  reasoning encrypted only; an assistant turn replays its text + calls). A replayed
  `function_call`/`function_call_output` pair was accepted (probe 3).
- Answer: SSE `response.created`, `response.output_item.added` (a `function_call` opens a tool call),
  `response.output_text.delta`, `response.function_call_arguments.delta`,
  `response.reasoning_summary_text.delta`, `response.completed` (with `usage.input_tokens` /
  `output_tokens` / `input_tokens_details.cached_tokens` / `output_tokens_details.reasoning_tokens`),
  `response.failed`, plus `in_progress`, `content_part.*`, `metadata`, `*.done` (ignored).
  `chatgpt_api::stream::Translator` maps them to OpenAI chunks; an event with nothing to map goes
  out as `api_proxy::PING` (keepalive for the harness idle guard; `api_proxy::relay::Events`, [api-proxy](api-proxy.md#relay)). A one-shot caller is answered from
  the collected stream (`collected`).
- Effort `ultra` on `gpt-6-luna` / `gpt-5.6-luna` answers
  `400 Invalid value: 'ultra'. Supported values are: 'none', 'minimal', 'low', 'medium', 'high', 'xhigh', and 'max'.`
- Usage counters: `stream::usage_of` forwards `input_tokens_details.cached_tokens` as
  `prompt_tokens_details.cached_tokens` and `cache_write_tokens` as
  `prompt_tokens_details.cache_creation_tokens` (the key `CallUsage::read` bills as a cache write);
  the TTL split `cache_write_tokens_details.ttl_{30m,12h}_tokens` rides along as
  `cache_write_ttl_{30m,12h}_tokens` and logs INFO `op=chatgpt_api.cache_write`. The bot has no
  30 m/12 h bucket, so a write lands in `turn_usage.cache_write_5m` ([token-usage](token-usage.md)).
  Measured 2026-11-20 (smoke S11.198, two `Ping` turns on one thread key, 14.8k input each): the
  backend reported `cached_tokens = 0` **and** `cache_write_tokens = 0`; production traffic of
  2026-11-19/20 shows reads only (55 % of prompt tokens), never a write, and its prompt cache fills
  lazily (warm-up, not per request) - see
  [spikes](spikes.md#chatgpt-subscription-prompt-cache-2026-11-20-owner-request-result-inconclusive-no-code-change).
- Response headers also carry `x-codex-primary-used-percent` / `x-codex-secondary-*` (not read; the
  bars come from `/wham/usage`).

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
pre-open ping sends none); the route uses it as `prompt_cache_key` and logs it as `thread`.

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

- `cargo test -p bot --lib chatgpt_api` (26): auth.json parse (account, issuer, client, JWT `exp`),
  missing / API-key-only file, `CODEX_HOME`, 5-min rule, refresh form, refresh answer with and
  without rotation, write-back keeping every field; request translation (system hoist, images,
  calls + results, tools, tool_choice, Luna `ultra`->`max`); stream translation (text, reasoning,
  tool calls, usage, `length`, failed); route tests on a stub backend+issuer: headers, prompt cache
  key, one-shot collect, two concurrent turns on an expired login = one refresh written back, 401
  refresh + retry, 429 + retry-after, 400/401/403/502, `/models`, `/usage` -> bars.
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
  (`Ping` at `low`, 4.8 s + 2.7 s), `input 14862 / 14876`, `cache_hit 0 / 0`, `cache_write 0 / 0` -
  the backend reports neither a read nor a write for a short turn even on a warm thread key.

## Files

- `crates/bot/src/chatgpt_api/mod.rs` — config, routes, guard, effort clamp, headers, token cache,
  refresh lock, 401 retry, stream / collect, usage parse.
- `crates/bot/src/chatgpt_api/token.rs` — auth.json read, JWT expiry, refresh form, write-back.
- `crates/bot/src/chatgpt_api/request.rs` — chat-completions -> Responses body.
- `crates/bot/src/chatgpt_api/stream.rs` — Responses SSE / response -> OpenAI chunks / completion.
- `crates/bot/src/backends.rs` — `on_chatgpt_api` (thread key), `chatgpt_limits` (5h/7d bars).
- `crates/bot/src/lifecycle/wiring.rs` — serves the routes when `chatgpt_api` is on.
- `crates/bot/src/backend_taxonomy.rs` — the provider's name, order, models; `ultra` effort label.
- `config.example.toml` — `[saengharness] chatgpt_api`, `chatgpt_client_version`,
  `[provider_chatgpt]`, `[profile_chatgpt*]`.
- `tests/smoke_chatgpt.rs` — the live smoke.
