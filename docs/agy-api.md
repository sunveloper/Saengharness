# agy-api — retired record

**Retired 2026-12-02.** This page records what the `/agy/v1` proxy was and where each piece
went; nothing here describes live behaviour. Since 2026-12-05 the `agy` backend runs again, only
through the unmodified CLI over ACP (`agy acp`, [agy](agy.md#wiring-backendsagy_turnrs)); the
proxy, the Anvil provider and the sub-agent tool below stay retired.

## What it was

`bot::agy_api` served `POST /agy/v1/chat/completions` (streaming and one-shot) and
`GET /agy/v1/models` on the memory-API socket (`SAENGHARNESS_LOUNGE_PORT`, [memory-api](memory-api.md)).
It rebuilt the exact envelope a real `agy` (Antigravity CLI) turn sends — consumer OAuth client,
pinned CLI User-Agent, protobuf-JSON bootstrap metadata, tier-suffixed wire model — against
Google's Cloud Code endpoints, spending the CLI's own OAuth token
(`~/.gemini/antigravity-cli/antigravity-oauth-token`, else its Credential Manager entry
`gemini:antigravity`). A harness profile reached it as a plain OpenAI provider through
`[provider_agy] base_url = "http://127.0.0.1:<port>/agy/v1"`. Based on OmniRoute `1ac00b05`
(`open-sse/executors/antigravity.ts` and its siblings).

The owner accepted the risk that Google's terms expect Antigravity traffic from the IDE/CLI, so
sending this identity from another client could get the account suspended.

## What replaced it

- `crates/bot/src/agy_api/` is deleted; the two `/agy/v1/*` routes are in no router, no
  `web_docs::ROUTES` row and no `docs/openapi.yaml` path, and `docs/web-routes.md` lists neither.
- `[saengharness] agy_code_api` is gone from `config.example.toml`; an older `config.toml` may still
  hold the line, and repair leaves it alone. [config](config.md#agy-settings-botagyagysettingsfrom_settings).
- `[provider_agy]` and the four `[profile_agy*]` blocks left `config.example.toml`.
  `dashboard::provider_options` and `profile_panel::provider_shown` hide the provider even when an
  older `config.toml` still holds it.
- The `agy` backend left `backend_taxonomy::BACKENDS` and `dispatch::BACKENDS` and a turn on it
  refused with `Gemini (agy) is disabled` (2026-12-02 to 2026-12-05; now back over ACP), and the
  Gemini sub-agent tool (`gemini_subagent`, `bot::mcp_subagent`) refuses the same way and is no
  longer registered or written into a claude `--mcp-config`.
- The retained, unreachable code is the print-mode loop in `crates/bot/src/agy/` (`run.rs`,
  `stream.rs`, `watch.rs`) and `crates/bot/src/mcp_subagent.rs`; their own unit tests still
  cover it ([agy](agy.md)).

## Terms-compliant path (study of nightly-labs/openbot, 2026-12-04)

Antigravity terms (https://antigravity.google/terms, clause "Do not abuse"): forbidden = (a) Antigravity
OAuth tokens/entitlements used directly by third-party software (this page's `agy_api`), (b) modified or
bypassed runtime, or the harness used as a raw model proxy for an external agent loop (an Anvil
`[provider_agy]` profile), (c) sharing/pooling/reselling entitlements. Allowed = the unmodified CLI through
its supported interfaces: ACP UI wrapper, tool/sub-agent of another harness, headless CLI, MCP/skills/rules.

OpenBot (TypeScript, local clone `F:/1/_TypeScript/openbot`) provider id `antigravity`, label "Gemini";
it does not use Google's `gemini-cli`:
- Spawns `antigravity acp --gemini-dir=<abs GEMINI_HOME> --app-data-dir=antigravity-acp` over ACP
  (`@agentclientprotocol/sdk`); `src/backend/provider-drivers.ts` (`antigravityArgv`, `ANTIGRAVITY_ENV`),
  flavor `src/backend/acp-flavor-antigravity.ts`. Never resolves the CLI from `PATH` (the IDE ships another
  `antigravity`); downloads the official archive on the user's machine (no redistribution).
- Sign-in only through the CLI: ACP `authenticate` `oauth-personal`, or `agy acp --login` (code paste,
  `SSH_CONNECTION` set so it prints the link only). Optional `GEMINI_API_KEY` via the `gemini-api-key` method.
- Token file read only for `id_token_email`; never sent anywhere. No Cloud Code (`cloudcode-pa`,
  `v1internal`) call; quota via the CLI's headless `agy -p /usage --output-format json` with
  `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`, `AGY_CLI_DISABLE_AUTO_UPDATE=true`, stops if the answer has
  `num_turns > 0` or a `conversation_id` (billed prompt) (`src/backend/antigravity-usage.ts`).
  Saengharness now uses this path ([agy quota bars](agy.md#quota-bars-agyusagers-design-agy-usage-part-1)):
  argument list only; a shell string under Git Bash/MSYS rewrites `/usage` to a path and the CLI bills it
  as a prompt.
- Multi-account = one `GEMINI_HOME` per account; never an automatic account pool/rotation (Google may suspend).

Saengharness against it: the retained `agy` CLI backend ([agy](agy.md): `agy --input-format stream-json
--output-format stream-json ...`, headless, own sign-in, no token use) sits in the allowed set; only the
deleted `agy_api` broke clause (a)/(b). Owner chose 2026-12-04 a new ACP backend instead: [design](designs/agy-acp-backend.md).
