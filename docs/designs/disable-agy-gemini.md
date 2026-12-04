# Disable Gemini / agy

Owner 2026-12-02: the app must not be able to use Gemini or agy any more (a policy warning).

## Goals

- Anvil's 🏢 provider select never shows `Gemini` (`agy`), even when the owner's `config.toml`
  still holds `[provider_agy]` / `[profile_agy*]`.
- The bot serves no `/agy/v1/*` route.
- Backend `agy` is not offered anywhere and a turn on it is refused with a clear message
  instead of running the agy CLI.

## Non-Goals

- Deleting the agy backend code (`crates/bot/src/agy/`, `backends/agy_turn.rs`, `agy.rs`).
  It stays compiled but unreachable; keeps the diff small and reversible.
- Touching any historical doc row, smoke-check row or done-log entry: they record what
  happened; the feature docs get a retired banner instead.

## Design

- D1 — provider: remove the `agy` entry from `backend_taxonomy::ANVIL_PROVIDERS`, and have
  `dashboard::provider_options` skip `provider.name == "agy"`; drop `[provider_agy]` and the four
  `[profile_agy*]` blocks from `config.example.toml` plus the `[saengharness] agy_code_api` key.
- D2 — backend: remove `"agy"` from `backend_taxonomy::BACKENDS` and `dispatch::BACKENDS` (the one
  list every select and validator reads). `thread_naming::ALIASES` (`gemini` -> `agy`) and
  `agy::OLD_KEY` stay so old stored values still resolve, then hit D3.
- D3 — refusal: `backends/agy_turn.rs` returns an error `Gemini (agy) is disabled` before it
  spawns the CLI; the turn ends with that text in the thread.
- D4 — route: delete `crates/bot/src/agy_api/`, its wiring block and token plumbing, its
  `web_docs` entries, `backends.rs`'s `agy_api::serves` branch, `profiles.rs`'s agy effort
  special case, `docs/openapi.yaml` items, the `tests/smoke_agy_api.rs` file and the agy row in
  `tests/smoke_api_proxy.rs`. `docs/agy-api.md` gets a "retired 2026-12-02" banner.

## Implementation plan

W1 (one coder, one branch):
1. `crates/bot/src/backend_taxonomy.rs` — drop the `agy` provider and the `agy` backend entry.
2. `crates/bot/src/dispatch.rs`, `crates/bot/src/dashboard.rs` — drop `agy` from the backend
   list; skip the `agy` provider in `provider_options`.
3. `crates/bot/src/backends/agy_turn.rs` — refuse before spawn.
4. `crates/bot/src/lib.rs`, `lifecycle/wiring.rs`, `web_docs.rs`, `backends.rs`, `profiles.rs`,
   `claude_api/mod.rs` — remove `agy_api` references; delete `crates/bot/src/agy_api/`.
5. `config.example.toml` — drop the agy keys/profiles.
6. Tests: `crates/bot/tests/backend_taxonomy.rs`, `dashboard.rs`, `profiles.rs`, `backends.rs`,
   `smoke_api_proxy.rs`, `smoke_backend_taxonomy.rs` updated; new assert that `provider_options`
   hides `agy` while the config still holds it; `tests/smoke_agy_api.rs` deleted.
7. Docs: `docs/dashboard.md`, `docs/config.md`, `docs/web-routes.md`, `docs/openapi.yaml`,
   `docs/agy-api.md` (retired banner), `README.md` row.

## Verification

- `cargo check -p bot`
- `cargo test -p bot backend_taxonomy`
- `cargo test -p bot dashboard`
- `cargo test -p bot profiles`
