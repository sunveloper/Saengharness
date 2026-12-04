# claude-api — a plain Anthropic API key behind a local OpenAI-compatible API

`bot::claude_api` serves `POST /claude_api/v1/chat/completions` (streaming and one-shot) on the
memory-API socket (`docs/memory-api.md`), spending a **plain Anthropic API key** the way the
Anthropic Messages API documents it. A harness profile reaches it as a plain OpenAI provider —
the same shape as [cc-api](cc-api.md) (the subscription provider), minus the Claude Code identity.

It is the Anvil provider `claude_api`, shown as **Claude (API Key)** next to **Claude
(Subscription)** (`cc`) in `backend_taxonomy.rs` (owner 2026-11-10, gate B); model and effort
selection mirror the subscription provider.

Based on OmniRoute's `anthropic` provider — `open-sse/config/providers/registry/anthropic/index.ts`
(authType `apikey`, `x-api-key`, baseUrl + `?beta=true`) and `open-sse/config/anthropicHeaders.ts`
(`ANTHROPIC_BETA_API_KEY`): "Plain API-key requests do not use the Claude Code wire protocol or
OAuth". Body and response translation reuse `bot::cc_api::request` (new `Mode::ApiKey`) and
`bot::cc_api::stream`.

## What it does NOT send (vs cc-api)

No CLI identity rides the wire: no `x-anthropic-billing-header` system line, no sentinel, no
`metadata.user_id`, no tool-name cloaking, no CCH signature, no `X-Stainless-*` / `x-app` CLI
fingerprints, no OAuth bearer. Headers: `x-api-key`, `anthropic-version: 2023-06-01`,
`anthropic-beta` = the API-key set (`interleaved-thinking`, `context-management`,
`prompt-caching-scope`, `advanced-tool-use`, `effort`, `structured-outputs`, `fast-mode`,
`redact-thinking`, `token-efficient-tools`, `advisor-tool`, `extended-cache-ttl`,
`cache-diagnosis`, `code-execution`).

Kept from cc-api's translation: message/tool/image conversion, the prompt-cache breakpoints,
`reasoning_effort` → `output_config.effort`, the `max_tokens` cap (`MAX_OUTPUT_CAP` 128 000),
streaming and one-shot translation, the 128 MB body cap, the idle-timeout rules.

## Enable

```toml
[saengharness]
claude_api = true         # false = do not serve the routes

[provider_claude_api]
base_url = "http://127.0.0.1:8766/claude_api/v1"
api_key = "sk-ant-..."    # the Anthropic API key (dashboard 🔑 / !key)
efforts = "low,medium,high,xhigh,max"
```

Key: `keys::SAENGHARNESS_CLAUDE_API` (generated from `config.example.toml`). Startup repair adds the
`[provider_claude_api]` / `[profile_claude_api*]` sections to an older `config.toml`. Same
pinned-port rule as cc-api: `lounge_port = 0` (OS-picked) leaves the base_url pointing at nothing.

## Auth flow

The provider is deliberately **not** in `Backends::on_own_api`: the harness sends the provider's
`api_key` as `Authorization: Bearer`, and the endpoint forwards it as `x-api-key`. So there is no
thread-key override, no Claude account pinning, no usage fetcher — a missing or blank key refuses
locally with HTTP 401 (ERROR log names `[provider_claude_api] api_key`), and nothing goes
upstream.

## Verification

- `claude_api::tests` (stub upstream): x-api-key + version + beta passthrough, no identity in the
  body, missing/blank key refuses with no upstream call, streaming translation, `serves()` prefix
  isolation from cc-api / agy-api.
- `cc_api::request::tests`: the `Mode::ApiKey` body shape (no prelude/metadata/signature; shared
  conversion, cache breakpoints, effort, output cap intact); the `Mode::ClaudeCode` tests stay.
- `backend_taxonomy::tests`, `dashboard` select tests, and smoke
  `smoke_backend_taxonomy::the_shipped_profiles_render_the_owner_names_in_order` carry the rename
  and the new provider.
- Smoke S11.152 (`tests/smoke_claude_api.rs`, live `#[ignore]`): a real one-shot Haiku turn and a
  real `saengharness harness run` through the served route; runs once `[provider_claude_api] api_key`
  is set (`SAENGHARNESS_SMOKE_ANTHROPIC_KEY` overrides).

## Files

- `crates/bot/src/claude_api/mod.rs` — routes, chat handler, upstream headers; guard + stream relay in [api-proxy](api-proxy.md).
- `crates/bot/src/cc_api/request.rs` — `Mode` (`ClaudeCode` | `ApiKey`).
- `crates/bot/src/cc_api/stream.rs` — response translation (shared).
- `crates/bot/src/backend_taxonomy.rs` — the provider's name, order and models.
- `config.example.toml` — `[saengharness] claude_api`, `[provider_claude_api]`, `[profile_claude_api*]`.
- `tests/smoke_claude_api.rs` — the live smoke.
