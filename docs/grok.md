# grok — the Grok CLI subscription behind a local OpenAI-compatible API

The Grok CLI as its own backend (`!grok`, `grok agent stdio` over ACP) is [grok-cli](grok-cli.md).

`Grok (Subscription)` is Anvil provider `grok` (`[provider_grok]`, display name in
[dashboard](dashboard.md#backend-taxonomy)). `bot::grok_api` serves `POST /grok/v1/chat/completions`
(streaming and one-shot), `GET /grok/v1/models` and the [media routes](#media-routes) on the memory-API socket
(`SAENGHARNESS_LOUNGE_PORT`, [memory-api](memory-api.md)), and forwards each call to the Grok CLI's
own chat proxy `https://cli-chat-proxy.grok.com/v1/chat/completions`, spending the **Grok CLI's
OAuth login** (`~/.grok/auth.json`). Owner 2026-11-17, design B (the bot owns the route and the
refresh), modelled on [cc-api](cc-api.md) and [opencode-go](opencode-go.md).

**Risk, accepted by the owner:** xAI expects the CLI proxy's traffic from the Grok CLI itself; sending
the CLI's login and version header from another client may break any day (a new required header, a
version floor) or get the account limited. Enabled by default; `[saengharness] grok_api = false`
turns the routes off.

## The wire contract (measured 2026-11-17, CLI 1.0.88)

- The proxy is OpenAI chat-completions as is: the bot passes the body and the answer through
  (SSE chunks with `reasoning_content`, `usage` in the last chunk / the completion). No
  translation, no identity cloak.
- `Authorization: Bearer <key>` (the access token from `auth.json`, a JWT from `auth.x.ai`).
- **`x-grok-client-version` is required.** Without it every call answers
  `426 {"error":"Your Grok CLI version (none) is outdated. Please update to version 1.0.13 or later via grok update ..."}`;
  with `1.0.88` the same call answers 200. The value is `[saengharness] grok_client_version`
  (default `1.0.88`, `keys::SAENGHARNESS_GROK_CLIENT_VERSION`); a 426 reply carries the hint
  `(raise [saengharness] grok_client_version ...)` so the next floor bump is a config edit.
- A bad or expired token answers `401 {"error":"Invalid or expired credentials ..."}`.
- `max_tokens` 131072 (the harness fallback) is accepted.
- `GET /v1/models` upstream lists 4 models, all `context_window` 256000 (500000 also offered);
  `reasoning_efforts` `low/medium/high/xhigh` (labels Low/Medium/High/Extra High), `grok-4.5`
  `low/medium/high` only. The wire model in the answer is `<id>-build` (`grok-4.7-build`).
  The list holds chat models only; the image/video routes exist all the same
  ([media routes](#media-routes), probed 2026-11-25).

## Models and efforts

| profile | model | name | efforts |
|---|---|---|---|
| `grok` (default) | `grok-4.7` | Grok 4.7 | low, medium, high, xhigh |
| `grok47fast` | `grok-4.7-build-fast` | Grok 4.7 Fast | low, medium, high, xhigh |
| `grok46` | `grok-4.6` | Grok 4.6 | low, medium, high, xhigh |
| `grok45` | `grok-4.5` | Grok 4.5 | low, medium, high (xhigh sent as high) |

- Taxonomy order (`backend_taxonomy::ANVIL_PROVIDERS`, after `opencode_go`): 4.7 Fast, 4.7, 4.6,
  4.5. Every shipped profile: `effort = "medium"`, `context_tokens = 256000`.
- `[provider_grok] efforts = "low,medium,high,xhigh"`; the harness sends the profile's effort as
  `reasoning_effort`. The route clamps `xhigh` -> `high` on `grok-4.5` (`grok_api::clamp_effort`,
  INFO `grok-api: effort clamped`); every other value goes upstream unchanged.
- Effort label: the shared `backend_taxonomy::EFFORTS` names `xhigh` **Extra** on every renderer
  (⚡ selects, job card). A per-provider label ("Extra High", the owner's and the
  proxy's word) is not cheap: `effort_label(effort)` takes no provider, and its 3 callers plus
  `ladder_options`' 7 callers (dashboard, sub-agent) would all have to pass one, or the
  renderers would disagree. Kept the shared label (owner may ask for the wider change).
- Pricing: a subscription, like cc: no `[pricing_*]` section. The embedded models.dev table holds
  `grok-4.5`/`4.6`/`4.7` list prices, so a turn's `$` line shows the list-price equivalent (as cc
  does for Claude), not a bill.

## Credential: `auth.json` and refresh

- Path: `<GROK_HOME>/auth.json` when env `GROK_HOME` is set, else `~/.grok/auth.json`
  (`grok_api::auth_path`).
- Shape: one top-level entry `"<issuer>::<client id>"` whose object holds `key` (access token),
  `refresh_token`, `expires_at` (RFC 3339, ~6 h after issue), `oidc_issuer`
  (`https://auth.x.ai`), `oidc_client_id`, `auth_mode` `oidc`, plus account fields (`user_id`,
  `email`, `team_id`, retention flags, ...) the bot never reads (`grok_api::token::parse`).
- Refresh when `expires_at - now <= 5 min` (`token::fresh`) or upstream answers 401 (once per
  call): `POST <token_endpoint>` form `grant_type=refresh_token&refresh_token=..&client_id=<oidc_client_id>`
  (public client, no secret). `token_endpoint` comes from `<oidc_issuer>/.well-known/openid-configuration`
  (once per process; `https://auth.x.ai/oauth2/token` on 2026-11-17), falling back to
  `<issuer>/oauth2/token`.
- Serialized: one `tokio::sync::Mutex` per process. Under it the file is **re-read first**: if
  the CLI (or a turn that held the lock first) already wrote a fresh or different token, that one
  is used and nothing is refreshed.
- Write-back (`token::write`): re-read the file, replace only `key`, `refresh_token` (when the
  answer rotated it) and `expires_at` inside the same entry, keep every other field in its order
  (`serde_json` `preserve_order`), keep a trailing newline only if the file had one, write
  `auth.json.saengharness.tmp` and rename it over the file.
- A refresh token is single-use if xAI rotates it: when the CLI and the bot refresh at the same
  moment one side gets `invalid_grant`; the route then answers 401 `grok token refresh failed`
  and `grok login` fixes it.
- Logs: `op=grok_api.refresh outcome=ok|failed reason="expires within 5 min"|"upstream 401" rotated=.. expires_at=..`,
  `op=grok_api.chat` (`turn opened`, `upstream refused the turn status=..`), never a token: each
  token read is added to the global redactor (`common::redact::global().add_value`), and a
  refusal body is redacted before it is logged.

## Grok CLI UI settings (not bot config)

The owner listed `yolo = true`, `permission_mode = "always-approve"`,
`default_selected_permission = "always_allow_all_sessions"`. They are `[ui]` keys of the CLI's
own `~/.grok/config.toml` (already set there): they steer the CLI's tool-approval prompts and
have no effect on the HTTP calls this route makes. Anvil runs its own tools, so the bot has no
config for them.

## Enable

```toml
[saengharness]
grok_api = true                 # false = do not serve /grok/v1
grok_client_version = "1.0.88"  # x-grok-client-version; raise it on a 426
lounge_port = 8766              # MUST be pinned, as for cc-api

[provider_grok]
name = "Grok (Subscription)"
base_url = "http://127.0.0.1:8766/grok/v1"
api_key = ""                    # ignored: the CLI login is the credential
efforts = "low,medium,high,xhigh"

[profile_grok]
name = "Grok 4.7"
provider = "grok"
model = "grok-4.7"
effort = "medium"
context_tokens = 256000
```

Startup repair adds the keys and sections to an older `config.toml`. Log in once with the Grok
CLI (`grok login`) on the bot's Windows account. Pick it with `!model grok` or the dashboard.

## Routes

| Route | Notes |
|---|---|
| `POST /grok/v1/chat/completions` | OpenAI body in, passthrough out. 400 bad body / no `model`; 401 no login (`run grok login`) or refresh failed; 502 `upstream_error` when the proxy is unreachable or a stream breaks; otherwise the proxy's status with `{"error": {"message", "type": "api_error"}}` and its `retry-after`. Stream idle 300 s (`cc_api::UPSTREAM_IDLE`), one-shot 600 s. |
| `GET /grok/v1/models` | The taxonomy's Grok models with `name`, `context_window` 256000 and `reasoning_efforts` (`grok_api::efforts_of`). |
| `GET /grok/v1/usage` | Upstream `GET /billing?format=credits` with the login (same refresh + one 401 retry as a turn), body and status passed through; 502 `upstream_error` when unreachable. Timeout 5 s. See [usage bar](#usage-bar-owner-2026-11-19). |
| `POST /grok/v1/images/generations` | [Media](#media-routes): upstream `POST /images/generations`, body + `Content-Type` as sent. Timeout 600 s. |
| `POST /grok/v1/images/edits` | Same, upstream `/images/edits`. |
| `POST /grok/v1/videos/generations` | Same, upstream `/videos/generations`; answers `{"request_id"}`. |
| `GET /grok/v1/videos/{id}` | Upstream `GET /videos/{id}` (poll: `status` `pending`/`done`/`failed`/`expired`, `video.url` when done). `id` must be 1-128 of `A-Za-z0-9_-`, else 400 `invalid_request_error`, nothing upstream. Timeout 30 s. |

Guard: `Host` must be `127.0.0.1:<port>` / `localhost:<port>`, else 403. Thread key: a harness
turn on this provider sends `saengharness-thread-<id>` (`Backends::on_grok_api` in `on_own_api`;
the pre-open ping sends none); it is logged as `thread` for attribution, the one CLI login pays.

## Media routes

Owner 2026-11-25 (gate A): images and videos on the **subscription login only, no xAI API key**;
LAN peers that pass the [LAN gate](web-routes.md#lan) may call them (they spend the plan).
Request/answer shapes for a caller (LLM or script): [`openapi.yaml`](openapi.yaml) tag `grok-media`,
served as `GET /openapi.yaml` ([web-routes](web-routes.md#openapi)).

- Found (2026-11-25): Grok CLI 1.0.88 has `/imagine` + `/imagine-video` (`~/.grok/docs/user-guide/04-slash-commands.md`)
  and `grok.exe` holds `ImageGenClient`/`VideoGenClient` with `/images/generations`, `/images/edits`,
  `/videos/generations`, `/videos/` and the text "Image generation is a SuperGrok feature and isn't
  available on the free or X Basic tier". Probe on the proxy with the login (no spend):
  `POST /v1/images/generations {}` = `400 {"code":"invalid-argument","error":"Prompt cannot be empty. Please provide a prompt."}`,
  `GET /v1/videos/probe-0` = `400 {"code":"invalid-argument","error":"Malformed request ID"}`.
  No `x-grok-session-id` needed (the CLI sends one; S11.270/S11.271 pass without it).
- `grok_api::media`: each route forwards the caller's body and `Content-Type` unchanged (default
  `application/json`) with the login's bearer + `x-grok-client-version`; the caller's own
  `Authorization` (`api_secret`, `saengharness-thread-<id>`) never goes upstream. Shared with chat:
  `grok_api::with_login` (token, refresh, one retry on 401, 502 on transport failure or no headers
  in 300 s) and `grok_api::refusal` (non-2xx -> `{"error":{"message","type":"api_error"}}`, the
  proxy's status + `retry-after`, 426 hint). A 2xx answer (status, `Content-Type`, bytes) comes
  back as is.
- Wire (xAI image/video API shape, [docs.x.ai](https://docs.x.ai/developers/model-capabilities/imagine)):
  image body `{"model","prompt","n","aspect_ratio","resolution","response_format"}`, answer
  `data[].url` (`https://imgen.x.ai/...`, temporary) or `b64_json`; edit adds
  `"image": {"url": <url or data URI>, "type": "image_url"}`; video body
  `{"model","prompt","duration" 1-15,"resolution" 480p|720p|1080p,"aspect_ratio","image"}`.
- Models (strings in `grok.exe` 1.0.88, both answered 200): `grok-imagine-image-quality`,
  `grok-imagine-video-1.5`. The proxy decides; the CLI's `features.image_gen_model_override` empty =
  "the remotely configured default". No `/grok/v1/models` entry for them.
- Logs: INFO `op=grok_api.media route= thread= status= bytes= answer_bytes= ms= grok-api: media call answered`;
  WARN `... grok-api: upstream refused the media call` (status), `grok-api: video id refused`
  (first 40 chars of the id), `grok-api: upstream unreachable` (`what`=route). No body, no token.
- Not built: `/videos/edits`, `/videos/extensions`, Files API, a quota cap.
- ComfyUI dropped (owner 2026-11-25): a spec for the `comfyui-grok-local` node asked for
  `grok-imagine-image-2.0`, `response_format: "b64_json"`, `images: [<data: URL>]` (1-3),
  `GET /videos/{id}/content` and `/grok/v1/models` entries with `type` image/video/chat. The owner
  calls the routes directly instead, so none of it is built; the upstream acceptance of those
  fields is untested (needs a quota-spending smoke). Unblock: the owner wants a ComfyUI node again.

## Usage bar (owner 2026-11-19)

- A Grok (Subscription) thread's ⏳ progress card and summary card draw ONE bar: `📅 7d <bar> N% · ↻ <left>`.
  No 5h, no 1m: the plan reports a weekly window only (owner gate answer, 2026-11-19).
- Source: `GET <proxy>/v1/billing?format=credits` (recorded `tests/fixtures/grok_billing_credits.json`):
  `config.creditUsagePercent` (rounded, clamped 0..=100) over `config.currentPeriod` of type
  `USAGE_PERIOD_TYPE_WEEKLY`; reset = `currentPeriod.end`. Other period type / no percent = no
  bar (`grok_api::parse_usage` returns `Err`, never a guessed window).
- Path: `Backends::grok_limits` (only when `on_grok_api`) -> `grok_api::fetch_weekly(<base_url>)`
  -> bot route `/grok/v1/usage`; cached 60 s (`OPENCODE_PROBE_TTL`, field `grok_weekly`). One
  resolver for both cards: `card_meter` (after `opencode_limits`) and `usage_limits`.
- Failure: INFO `op=grok_usage.fetch url=.. reason=..` and no bar; the turn is untouched.

## Verification

- `cargo test -p bot --lib grok_api` (25, media's 6 below included): auth.json parse (entry, issuer, client), missing /
  keyless file, `GROK_HOME`, the 5-min expiry rule, the refresh form + discovery URL, refresh
  answer with and without rotation, write-back keeping every other field and order, trailing
  newline; route tests on a stub proxy+issuer: bearer + version header + `xhigh` clamp, two
  concurrent turns on an expired login = one refresh written back, a 401 refreshes and retries
  once, 426 hint, 400/401/502 shapes, `/models`, the loopback guard.
- `test:bot/backends::harness_grok_turn_sends_the_thread_key_and_the_ping_none`.
- Media: `cargo test -p bot --lib grok_api::media` (6): body + content type untouched and the
  login's bearer upstream, video id round-trip, unsafe id 400 with no upstream call, 401 refresh +
  retry, refusal shape + `retry-after` + 426 hint, no login 401, dead proxy 502. Smoke S11.270
  (image + edit) / S11.271 (1 s video polled to `done`) in `tests/smoke_grok_media.rs`, live
  `#[ignore]`, spends plan quota: `cargo test --test all smoke_grok_media:: -- --ignored --nocapture --test-threads=1`.
- Usage bar: `grok_api::tests::the_billing_answer_reads_as_the_weekly_window_and_nothing_else_does`,
  `grok_api::tests::the_usage_route_refreshes_an_expired_login_and_passes_the_billing_through`,
  `test:bot/backends::a_grok_thread_draws_the_weekly_bar_with_its_reset_on_both_cards`; smoke
  S11.193 (`tests/smoke_grok_usage.rs`).
- Smoke S11.180 / S11.181 (`tests/smoke_grok.rs`, live `#[ignore]`, needs a Grok CLI login):
  the blank-version 426, then a real `saengharness harness run` through the real route on every
  model × effort (15 `Ping` turns). Run 2026-11-17: 15/15 exit 0 with an answer, 2.2-6.8 s each,
  46.2 s total.

## Known incidents

- 2026-11-17 20:10-20:25, harness idle trip (`llm: guard tripped ... Timeout { kind: Idle,
  limit: 280s }` + `Giving up ...`, job `40cea21a`, thread TH16). Root cause
  (confirmed from the log): the Grok proxy sent no response headers for 280 s. `grok-api: turn
  opened ms=` over 1974 turns: p50 1.5 s, p99 9.3 s; only 4 turns > 2 min (119 s, 257 s, 278 s,
  160 s), all in that window, all from the other busy thread TH17 on the same
  login; no 401/5xx. Suspected, unproven: xAI queues heavy concurrent turns on one login. The
  bot's idle retry (15 s) answered; no code bug. Since then the bot's retried run logs those two
  lines WARN ([harness env](harness.md), `SAENGHARNESS_BOT_IDLE_RETRY`). Lesson: a harness idle
  trip on Grok = check `turn opened ms=` around it before suspecting our code; the harness gives
  up at 280 s, before the route's own 300 s, so the route logs nothing for that turn.

## Files

- `crates/bot/src/grok_api/mod.rs` — config, routes, effort clamp, headers, token cache,
  refresh lock, 401 retry; guard + passthrough relay in [api-proxy](api-proxy.md).
- `crates/bot/src/grok_api/token.rs` — auth.json read, expiry, refresh form, write-back.
- `crates/bot/src/grok_api/media.rs` — image/video routes, video id check.
- `crates/bot/src/backends.rs` — `on_grok_api` (thread key), `grok_limits` (7d bar).
- `crates/bot/src/lifecycle/wiring.rs` — serves the routes when `grok_api` is on.
- `crates/bot/src/backend_taxonomy.rs` — the provider's name, order and models.
- `config.example.toml` — `[saengharness] grok_api`, `grok_client_version`, `[provider_grok]`,
  `[profile_grok*]`.
- `tests/smoke_grok.rs` — the live smoke.
- `tests/smoke_grok_media.rs` — the live media smoke (S11.270, S11.271).
