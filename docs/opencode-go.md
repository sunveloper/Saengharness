# opencode-go — the OpenCode subscription's Go gateway as an Anvil provider

`OpenCode Go (Subscription)` is Anvil provider `opencode_go` (`[provider_opencode_go]`, display
name in [dashboard](dashboard.md#backend-taxonomy)): the OpenAI-compatible
`https://opencode.ai/zen/go/v1` gateway of an OpenCode subscription, reached with a plain OpenCode
API key. The shipped profile `[profile_opencode_go]` runs `deepseek-v4.1-flash` (the default), and
another model is a `[profile_<name>]` with `provider = "opencode_go"`.

Based on OmniRoute's `opencode-go` provider — `open-sse/config/providers/registry/opencode/go/index.ts`
(base URL, `Authorization: Bearer`, chat-completions models) and
`open-sse/utils/opencodeHeaders.ts` (`applyCliDefaults` / `canonicalId`, the client identity the
gateway requires).

## The wire contract (measured 2026-11-11)

A bare `POST /zen/go/v1/chat/completions` with the right key answers

```json
{"type":"error","error":{"type":"MissingSessionID","message":"Request is missing x-opencode-session ..."}}
```

HTTP 400 — the identity header is the whole difference. With it the same body answers 200 (and a
`Ping` gets a reply; streaming works). Measured on 2026-11-11 with a real Go key:

- `x-opencode-session` alone is enough; `User-Agent` and the other identity headers are not
  required for Go (OmniRoute keeps an agent's own UA on this lane, `#15311`).
- Any non-empty value passes, but a malformed one is routed as an anonymous client (a raw upstream
  response id instead of the gateway's `gw-…`); the provider mints the canonical shape, as
  OmniRoute does, so one conversation groups as one client.
- The pay-as-you-go lanes (`/zen/v1`, `/inference/openai/v1`) answer `402 Insufficient balance` for
  the same key: the subscription's allowance rides the Go lane only.

## What the bot sends

`bot::opencode_go` mints the same set OmniRoute synthesizes (`applyCliDefaults`):

- `x-opencode-session`: `ses_` + 12 hex + 14 base62, from `sha256("opencode\0ses_\0" + seed)`. The
  hex half is OpenCode CLI's `Identifier.descending()` encoding (`~((ts << 12) | 1)` over 48 bits,
  counter pinned to 1), the shape the gateway's client validation and prompt-cache affinity key on.
  The seed is the Discord channel id, so every turn of a thread reuses its id and a new thread gets
  a new one.
- `x-opencode-request`: `msg_` + 12 hex + 14 base62 (not value-checked upstream).
- `x-opencode-client: desktop`, `x-opencode-project: global` (OmniRoute's defaults).

The bot resolves it in one place, `backends::harness_turn::opencode_headers`, for any provider whose
`[provider_<name>] base_url` host is `opencode.ai` (the Go and Zen hosts share it); every other
provider gets no extra header. The pairs ride the turn's child env as
`SAENGHARNESS_LLM_HEADERS` (JSON object, `bot::harness::HEADERS_ENV`), the harness reads it into
`ClientConfig::headers` ([llm](llm.md#client-clientrs)), and `common::llm` sends them on every
attempt, stream and non-stream alike.

## Front end for other applications

`[saengharness] opencode_api = true` serves `/opencode/v1/chat/completions` + `/opencode/v1/models` on
the memory-API socket: the OpenAI body is forwarded unchanged with this provider's key and the
identity headers below, so another app spends the subscription through the bot. A caller outside
loopback authenticates with `Authorization: Bearer <[saengharness] api_secret>`
([opencode-api](opencode-api.md)).

## Enable

```toml
[saengharness]
# nothing to switch on: the provider is a plain OpenAI-compatible endpoint

[provider_opencode_go]
base_url = "https://opencode.ai/zen/go/v1"
api_key = "sk-..."          # the OpenCode API key (dashboard 🔑 / `!key opencode_go`)

[profile_opencode_go]
provider = "opencode_go"
model = "deepseek-v4.1-flash"
context_tokens = 1000000   # owner 2026-11-21: every DeepSeek and GLM profile
max_output_tokens = 384000
```

Startup repair adds both sections to an older `config.toml` (`config.example.toml` holds them with
a blank key); the key is the owner's to paste, like every other provider key.

More shipped Go models (owner 2026-11-14; names in `backend_taxonomy::ANVIL_PROVIDERS`), priced at
Go's own rates by `[pricing_opencode_*]` with `provider = "opencode_go"`
([provider-scoped prices](config.md#price-overrides-pricingrs)), USD per 1M:

| profile | model | input | output | cache read | cache write |
|---|---|---|---|---|---|
| `opencode_go` | `deepseek-v4.1-flash` | 0.30 | 1.20 | 0.006 | 0 |
| `opencode_grok47` | `grok-4.7` | 2 | 6 | 0.5 | 0 |
| `opencode_dspro` | `deepseek-v4-pro` | 1.74 | 3.48 | 0.145 | 0 |
| `opencode_kimik3` | `kimi-k3` | 3 | 15 | 0.30 | 3 |
| `opencode_kimik31pro` | `kimi-k3.1-pro` | 3 | 15 | 0.30 | 3 |
| `opencode_glm53flash` | `glm-5.3-flash` | 0.15 | 0.50 | 0.03 | 0 |
| `opencode_haiku55` | `claude-haiku-5-5` | 0.10 | 0.50 | 0.01 | 0.125 |

- `deepseek-v4-pro` is also `[profile_deepseek_pro]` on DeepSeek direct at 0.66 / 1.98: the scoped
  section keeps the two apart. GLM-5.3-Flash sets `context_tokens = 1000000` (owner 2026-11-21, like
  every DeepSeek and GLM profile) and no `max_output_tokens`; Grok 4.7 / Kimi K3 / K3.1 Pro ship
  neither key (owner gave none): the harness default applies. Claude Haiku 5.5 (owner 2026-11-21)
  takes `context_tokens = 1000000` as well and no `max_output_tokens`; its `claude-haiku-5-5` is
  the same wire id the `cc` / `claude_api` Haiku profiles run, so only the scoped section prices
  a Go turn.
- A `!model` / dashboard pick shows the table name (`Grok 4.7`); a turn's cost reads
  `PricingMap::price_for(profile.provider, profile.model)`.
- 🧮 order (owner 2026-11-14): for `opencode_go` only, `dashboard::profile_options` sorts by
  `dashboard::by_price`: dearest output first, ties by input, cache read, cache write (rates from
  `dashboard::select_prices(config_file)` = the file's `[pricing_*]`, then the embedded table, on
  `opencode_go`), then the newer id (digit runs compare as numbers: `kimi-k3.1-pro` before
  `kimi-k3`). Unpriced models sort last. Every other provider keeps the taxonomy order. Same order
  on the backend 🧮, and the 🧩 sub-agent 🧮. Shipped order: Kimi K3.1
  Pro, Kimi K3, Grok 4.7, DeepSeek V4 Pro, DeepSeek V4.1 Flash, GLM-5.3-Flash, Claude Haiku 5.5
  (GLM-5.3-Flash and Claude Haiku 5.5 both bill 0.50 output; the dearer input puts GLM first).
- Tests: `test:bot/dashboard::opencode_go_models_list_dearest_output_first`; smoke S11.168
  (every shipped model answers + prices) and S11.169 (the select order read back from Discord). Pick the profile in a
thread with `!model opencode_go`, or make it a new thread's default on the dashboard.

## Verification

- `bot::opencode_go::tests` (3): the canonical `ses_` shape and its counter window, stable ids per
  seed and distinct across seeds, the header JSON for the OpenCode host only.
- `backends::harness_turn::tests::opencode_providers_get_the_identity_headers`: a provider on
  `opencode.ai` gets `SAENGHARNESS_LLM_HEADERS` with that thread's session; DeepSeek gets none.
- `harness::run::tests::extra_headers_come_from_the_headers_env`: JSON object → `ClientConfig`
  headers, blank/`{}` → none, malformed → the named error.
- `common::llm` tests: invalid header names/values are a `Config` error, Debug prints names only,
  and `extra_headers_ride_the_wire_on_stream_and_generate` records the headers on both calls.
- Smoke S11.153 (`tests/smoke_opencode_go.rs`, live `#[ignore]`): the real gateway refuses the call
  without the identity (`400 MissingSessionID`), serves it with the bot's headers, and a real
  `saengharness harness run` on the profile's env answers a `Ping` (exit 0, non-empty answer). Runs
  once `[provider_opencode_go] api_key` (or `SAENGHARNESS_SMOKE_OPENCODE_KEY`) holds a Go key.

## Usage bars (owner 2026-11-11)

A thread on this provider shows the same three limit bars Claude (Subscription) shows — `⏳ 5h`,
`📅 7d`, `🗓 1m` — on the job summary card and on the live ⏳ progress card, because both read
one resolver, `Backends::opencode_windows` (as `Limits` through `opencode_limits`): the summary
card through `usage_limits` after the turn, the progress card through `card_meter` once at job
start (owner 2026-11-12, answer A: a snapshot, not a per-tick read — the plan's percentages move
too little inside one job). Before 2026-11-12 `card_meter`'s usage closure read only the cc-api
account (`cc_account` → `None` on a Go thread), so the ⏳ card never drew a bar while the summary
card did. `jobs.rs` calls `card_meter` under `spawn_blocking`: the probe blocks up to 5 s.

   The path is real: `GET https://opencode.ai/zen/go/v1/usage` answers `401` without a key while
   `/zen/v1/usage` answers `404` (checked 2026-11-11), so an authenticated Go key is what decides
   between a percentage payload and the fallback below.

1. **The gateway first.** `GET <provider base_url>/usage` with that provider's key, `Accept:
   application/json`, 5 s. Any exported payments/pages answer is not a payload of percentages, so
   a `404`, a login page or a timeout simply falls through. The answer is cached for a minute
   (`OPENCODE_PROBE_TTL`): a job's card start and its summary, and the next job's, share it.
   The real answer (recorded 2026-11-19, `tests/fixtures/opencode_go_usage.json`):
   `{"usage": {"rolling": {"status": "ok", "percent": 5, "resetsAt": ..}, "weekly": {..}, "monthly": {..}}}`.
   Owner 2026-11-19: `rolling` matched no name, so the 5 h bar came from the ledger (73 % on the
   card while the plan page said ~5 %); a bare `rolling*` key that names no week or month is now
   the 5 h window.
   Resets (owner 2026-11-19): each window's `resetsAt` / `resets_at` / `reset_at` / `resetAt`
   (ISO-8601 or epoch s/ms) lands in `Windows.resets` → `Limits.resets`; the bar appends
   `· ↻ <left>` (`jobs::summary::reset_left`: `4h 24m`, `3d 14h`, `7m`; Thai `4 ชม. 24 นาที`) on
   both cards. A ledger-filled window has no reset, so no suffix. Claude bars read their own
   `resets_at` the same way ([claude-accounts](claude-accounts.md)); a past reset shows no suffix.
   Field names accepted (`opencode_usage::parse`): `five_hour` / `rolling_5h` / `rolling` / `5h`,
   `seven_day` / `weekly` / `7d`, `monthly` / `1m`, each as an object with `utilization`,
   `percent`, `usage_percent`, `used_percent` or `ratio` (0..1 → %), or a list of
   `{"window": "5h", "percent": 12}` entries.
   A *partial* answer keeps the bars it does not report: the two sources merge window by window
   (`opencode_usage::merge`), the gateway's number first. Owner 2026-11-12: a payload naming only
   `7d` and `1m` left the 5 h bar blank, so a turn showed no `⏳ 5h` at all.

2. **The ledger otherwise.** The bot's own `turn_usage` rows for the same model over the last
   5 h / 7 d / 30 d, divided by that window's share of `[saengharness] opencode_allowance_usd`
   (default `20.0`, the monthly price; `0` = no bars): 5 h = 20 %, 7 d = 50 %, 1 m = 100 %. A
   percentage never reads past 100 %.
   Price source (checked 2026-11-12, `PricingMap::find` on the real tables): `deepseek-v4.1-flash`
   hits the embedded models.dev row by exact key — `$0.31` in / `$1.23` out / `$0.01` cache read
   per 1M; no `[pricing_*]` override exists or is needed (`[pricing_deepseekflash]` is
   `deepseek-flash`, exact-only, never this id). The installed ledger's latest Go rows reproduce
   it to the cent (`in 102632 · out 45646 · cache_read 7995264` = `$0.167913`). The list price
   is a proxy for a subscription that bills no tokens: it only shapes the bars' share of
   `opencode_allowance_usd`.

Claude's payload has no month window, so its card keeps two bars; the third appears only when
`Limits.month` is set. Nothing is stored: the resolver reads the probe (once a minute) or the
ledger, and the renderers never keep their own copy.

Tests: `cargo test -p bot --lib opencode_usage` (endpoint, every payload shape, the ledger math),
`test:bot/job_summary::an_opencode_go_card_adds_the_month_bar_and_a_claude_one_never_shows_it`,
`test:bot/backends::opencode_windows_*` (the profile gate, the ledger fallback, the minute's cache,
and the probe on its own thread),
`test:bot/backends::an_opencode_go_card_meter_draws_the_three_bars` (the ⏳ card's meter and
`usage_limits` agree on a Go thread; red before 2026-11-12 with `usage() == None`).
Live: `test:root/smoke_opencode_usage::the_go_usage_endpoint_answers_or_the_ledger_draws_the_bars`
(S11.158) — the real gateway, the missing-endpoint fallback and the ledger bars;
`test:root/smoke_opencode_usage::the_go_progress_card_posts_the_three_bars_and_reads_them_back`
(S11.159) — the real gateway merged with one ledger row through `card_meter` (off the reactor, as
`jobs` calls it), the ⏳ card posted to the test channel and read back with all three bars.
Live 2026-11-12: the gateway answered `seven_day: 5, month: 2` and no 5 h window; the ledger row
filled `five_hour: 25`.

## Expired or invalid key (2026-12-11)

- Symptom: a turn ends `This API key has expired. Create a new API key in OpenCode Console` (HTTP 401, or 400 with that body). Signing in again does not renew a key.
- Bot: the turn reply starts `🔑 [auth]` and names the provider; ONE notice per provider goes to the main channel (`crate::auth_alert`, in memory, a restart re-arms it). Log: `auth: provider rejected key provider=.. source=turn|probe next="!key <provider>"`.
- The usage probe (`opencode_usage::fetch`) answering 401/403 raises the same alert (`source=probe`) before a turn fails; a later 200 does not clear it.
- Fix: make a new key in the OpenCode Console, save it with 🔑 on the dashboard or `!key opencode_go`; a saved key whose probe passed clears the alert.

## Files

- `crates/bot/src/opencode_go.rs` — the canonical ids and the header JSON.
- `crates/bot/src/backends/harness_turn.rs` — `opencode_headers` in `profile_env`.
- `crates/bot/src/harness.rs` — `HEADERS_ENV`.
- `crates/harness/src/run.rs` — `SAENGHARNESS_LLM_HEADERS` → `ClientConfig::headers`.
- `crates/common/src/llm/client.rs` — `ClientConfig::headers`, validation, `send_once`.
- `crates/bot/src/backend_taxonomy.rs` — the provider's display name and models.
- `config.example.toml` — `[provider_opencode_go]`, `[profile_opencode_go]`.
- `crates/bot/src/opencode_usage.rs` — the probe, the tolerant parser and the ledger fallback.
- `tests/smoke_opencode_go.rs` — the live smoke.
- `tests/smoke_opencode_usage.rs` — the live bars smoke (S11.158).
