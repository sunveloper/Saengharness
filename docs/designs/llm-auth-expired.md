# Provider auth failure: one clear notice, no retry, a !work card waits for a new key

Owner 2026-12-11. Status: approved and built 2026-12-11.

## Problem
2026-12-11 12:44 an Anvil turn on `opencode_glm53flash` ended with
`⚠️ Anvil error: Agent run error: This API key has expired. Create a new API key in OpenCode
Console ...` (OpenCode's own text; 12:44:08 the usage probe with the same key still answered 200).
Today:
- the reply is a generic `Anvil error`, naming no provider and no fix;
- every later turn on any `opencode_*` profile fails the same way, each with its own error post;
- a `!work` card whose turn fails this way ends `failed` and needs a manual re-arm
  (as 403795 needed today);
- the OpenCode usage probe sees 401 one poll early but only logs `probe answered status=401`.

## Goals
- A provider auth failure (A) is classified once, never retried, and posts ONE clear t!(th,en)
  notice naming the provider and the fix (🔑 on the dashboard / `!key <provider>`).
- A `!work` card hit by it waits (new status) and resumes by itself once a key for that provider
  is saved.
- (B) The OpenCode usage probe answering 401/403 raises the same notice before a turn fails.

## Non-Goals
- No automatic switch to another profile (option C, rejected for now).
- No key renewal: OpenCode says signing in again does not renew a key; the owner makes a new one.
- Claude / Codex / Grok / agy CLIs keep their own login errors (they are not API-key providers).

## Design
### D1 Classify in the LLM client (`crates/common/src/llm/error.rs`)
`LlmError::is_auth(&self) -> bool`: `Api` with `status_code` 401 or 403, or a message / body
that contains (case-insensitive) `api key has expired`, `invalid api key`, `incorrect api key`,
`invalid_api_key`, `unauthorized`, `authentication`. `Retry { errors }` = auth when its last error
is. 401/403 are already outside `is_retryable` (408/409/429/5xx); the step recovery
(`recovery.rs` `ProviderError`) must also not treat an auth error as transient: guard
`message_is_transient` with `!is_auth`.

### D2 Carry the kind out of the harness (`crates/harness/src/run.rs`, `cli.rs`)
`Output::Error { message, kind: Option<String> }` (serde `skip_serializing_if = None`, so older
readers and saved sessions stay valid); the step error branch (`run.rs` ~1439) sets
`kind: Some("auth")` when `error.is_auth()`. The `run_result` JSON line then carries
`output.kind = "auth"`.

### D3 Bot side: one notice per provider (`crates/bot/src/harness.rs`, `backends/harness_turn.rs`, new `crates/bot/src/auth_alert.rs`)
- `harness::parse_result` returns the kind with the text (`ParsedResult { text, kind }`).
- `harness_turn`: on `kind == "auth"` the turn's reply becomes
  `🔑 <provider display> rejected the API key (expired or invalid). Save a new key with 🔑 on
  the dashboard or \`!key <provider>\`; this thread continues once you resend.` (t!, th + en), the
  provider name from the resolved profile (`resolved.profile.provider`).
- `AuthAlert` (one per bot, in `Deps`): `raise(provider, source)` posts the same notice ONCE to
  the main channel per provider until `clear(provider)`; later raises only log
  `auth: alert suppressed`. `key_entry::apply` calls `clear(provider)` after a key saves and its
  probe passes. In memory: a restart re-arms it (at most one extra notice).
- Logs: `auth: provider rejected key provider=.. source=turn|probe next="!key <provider>"`.

### D4 `!work` card waits (`crates/bot/src/work.rs`)
- `TurnOutcome::Failed(reply)` whose reply starts with the auth marker (a fixed `AUTH_MARK`
  prefix exported by `auth_alert`, not the translated text) does not fail the card: the row
  goes to new status `waiting_key` (`WAITING_KEY`, icon 🔑, note = provider), the branch and
  session are kept, the batch is not stopped but the next card is not started either (same
  provider would fail too): the batch row goes `paused` with reason `waiting for key <provider>`.
- `watch_waits` also reads `waiting_key` rows: a row resumes (same path as `WAITING_DETAILS`,
  rerun in its thread) once `AuthAlert::is_clear(provider)`; after a restart (flag lost) it
  retries once per poll and goes back to `waiting_key` silently if it fails again.
- `recover` leaves `waiting_key` rows alone (like `deploying`).
- A paused batch resumes with its next card when its waiting row resumes.

### D5 Usage probe (B) (`crates/bot/src/opencode_usage.rs`)
`probe` on status 401 or 403 calls `AuthAlert::raise("opencode_go", "probe")` (no body parse);
200 after a raise does NOT clear it (only a saved key does).

### D6 Config
No new key: the behaviour is always on (an auth failure has no useful retry).

## Implementation plan
1. common: `LlmError::is_auth` + the transient guard. Tests in `error.rs` / `recovery.rs` unit
   tests: 401, 403, OpenCode's expired text in a 400 body, `Retry` wrapping one, a 429 is not auth.
2. harness: `Output::Error.kind`, set on auth. Test: `crates/harness/tests` fake provider answering
   401 -> `run_result.output.kind == "auth"`, one attempt only.
3. bot: `auth_alert.rs` (raise/clear/is_clear, dedupe), `parse_result` kind, `harness_turn`
   notice, `key_entry::apply` clear, `opencode_usage` 401 raise. Tests: `crates/bot/tests`
   `auth_alert` (one main post for two raises; clear re-arms), harness_turn reply text names the
   provider, probe 401 raises.
4. work: `WAITING_KEY`, batch pause, `watch_waits`, `recover`. Tests in `daily_work.rs`:
   `auth_failure_parks_card_waiting_key`, `waiting_key_resumes_after_key_saved`,
   `recover_keeps_waiting_key`, `batch_pauses_on_auth_and_resumes`.
5. Docs: docs/llm.md (auth class), docs/opencode-go.md (expired key: symptoms and fix, probe
   alert), docs/daily-work.md (`waiting_key` row state), docs/troubleshooting page if one lists
   backend errors.

## Verification
- `cargo test -p common llm`
- `cargo test -p harness auth`
- `cargo test -p bot --test all auth`
- `cargo test -p bot --test all daily_work`

## As built (drift review 2026-12-11)
- `AuthAlert` is a process global (`auth_alert::global()`), not a `Deps` field; tests use a
  unique provider name each.
- The reply names the raw provider id (`opencode_go`), not its display name; wording differs a
  little from D3 but keeps the 🔑 / `!key <provider>` fix.
- A paused batch stores the bare provider as its reason; the card text adds the wording.
- The first raise logs `auth: provider rejected key` twice (turn + alert); harmless.
- A key-parked card in a one-thread batch resumes on its own (`run_card`); the batch stays stopped.
