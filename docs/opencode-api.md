# opencode-api — the OpenCode Go gateway as a local OpenAI-compatible endpoint

`POST /opencode/v1/chat/completions` and `GET /opencode/v1/models` on the memory-API socket
(`[saengharness] lounge_port`, `0.0.0.0`): an OpenAI-compatible front end so another application can
spend the OpenCode subscription through this bot. Backed by `[provider_opencode_go]` — the body is
forwarded **unchanged**, because `https://opencode.ai/zen/go/v1` already speaks OpenAI; the client
identity headers the gateway demands are the whole difference ([opencode-go](opencode-go.md)).

Off by default in older configs, on in `config.example.toml` (`opencode_api = true`).

## The two routes

| Route | Body / answer |
| --- | --- |
| `POST /opencode/v1/chat/completions` | the caller's OpenAI body (`model`, `messages`, `tools`, `max_tokens`, `stream`) to `{base_url}/chat/completions` with `Authorization: Bearer <[provider_opencode_go] api_key>` and the identity headers; the answer passes back as it arrived — SSE `data: …` + `data: [DONE]` while streaming, one JSON body otherwise |
| `GET /opencode/v1/models` | the taxonomy's Go models (`backend_taxonomy::ANVIL_PROVIDERS`, provider `opencode_go`) as `{"object":"list","data":[{"id","object","owned_by","name"}]}` — no upstream call |

Rules and shapes the route enforces:

- `model` is required (400 `body: model is required`); an empty `[provider_opencode_go] api_key`
  refuses locally with 400 `api_key is empty` and never calls upstream.
- Upstream non-2xx: the status is passed through, the body is truncated to 2000 chars, `retry-after`
  is kept, and the reply is the OpenAI error envelope (`{"error":{"message","type"}}`).
- Upstream unreachable: 502 `upstream_error`; no answer headers within 300 s: 504.
- A body larger than `cc_api::MAX_BODY_BYTES` (128 MB) is refused.

## Identity

`opencode_go::headers_json(SESSION_SEED)` is injected on every call — `x-opencode-session`,
`x-opencode-request`, `x-opencode-client: desktop`, `x-opencode-project: global`. The seed is the
constant `"saengharness-opencode-api"`, so every external caller shares one gateway session: prompt-cache
affinity holds across calls and a caller cannot impersonate another client. Without
`x-opencode-session` the gateway answers `400 MissingSessionID` — measured in
[opencode-go](opencode-go.md#the-wire-contract-measured-2026-11-11).

## Reaching it from another machine or a container

The route accepts a Host the LAN gate admitted ([web-routes](web-routes.md#lan)): loopback, or for a
LAN peer an IP-literal Host on the port. A caller outside loopback authenticates with
`Authorization: Bearer <[saengharness] api_secret>` — one OpenAI-compatible credential, no Basic.

```
POST http://192.168.1.101:8766/opencode/v1/chat/completions
Authorization: Bearer <api_secret>
{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"ping"}],"stream":true}
```

A Docker container on the same host reaches it as `http://host.docker.internal:<port>/opencode/v1`.
Set `api_secret` before exposing the port: with neither `lan_password` nor `api_secret` set, a LAN
peer is not asked for anything at all.

## Used from ARTEX

An ARTEX LLM profile (`System → LLM`, format OpenAI) that runs the subscription through this bot:

| Field | Value |
| --- | --- |
| Base URL | `http://host.docker.internal:8766/opencode/v1` |
| Model | `deepseek-v4.1-flash` (any id `GET /opencode/v1/models` lists) |
| API key | the `[saengharness] api_secret` value (ARTEX requires a non-empty key) |
| Context window (K) | `1000` — the profile's `context_tokens`; ARTEX compacts at 200K otherwise |
| Max tokens | `384000` (the profile's `max_output_tokens`) |
| Streaming | on (the route streams SSE) |

## Files

- `crates/bot/src/opencode_api/mod.rs` — routes, upstream call, tests; guard + passthrough relay in [api-proxy](api-proxy.md).
- `crates/bot/src/lan.rs` — the Bearer credential (`SECRET_KEY`) next to the Basic password.
- `crates/bot/src/lifecycle/wiring.rs` — reads `[provider_opencode_go]` at boot and mounts the routes.
- `config.example.toml` — `opencode_api`.
- `tests/smoke_opencode_api.rs` — live smoke (S11.205).
