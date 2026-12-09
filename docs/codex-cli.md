# codex-cli backend

CLI self-update (`codex update`, only while idle): [cli-update](cli-update.md).

Backend key `codex` (label `ChatGPT`, emoji 🌀, shorthand alias `!chatgpt`): the unmodified OpenAI
Codex CLI through its own JSON-RPC server `codex app-server` (stdio, one JSON object per line, no
`jsonrpc` field), one process per turn. Since 2026-12-05. Design
[codex-cli-backend](designs/codex-cli-backend.md). Not the Anvil provider `chatgpt`
([chatgpt](chatgpt.md), `crates/bot/src/chatgpt_api/`): that one is untouched, its bars too.

## Files
- `crates/bot/src/codex.rs`: `KEY`, `DISPLAY_NAME`, `DROPPED_ENV`, `CodexSettings::from_settings`,
  `child_env(env)`, `install_hint()`.
- `crates/bot/src/codex/app_server.rs`: `AppServerClient` (CX1: `initialize`, `open_thread`,
  `run_turn`, `model_list`, `rate_limits`, `wait_notification`), `read_thread` / `save_thread`.
- `crates/bot/src/codex/config.rs`: `thread_config(web_search, disabled)`, `command_args(overrides)`.
- `crates/bot/src/codex/profile.rs`: `MODELS`, `EFFORTS`, `EFFORTS_NO_ULTRA`, `SCHEMA`
  (`codex_profile`), `REFRESH` (1 h), `listed_specs`, `checked_effort`, `DbStore`.
- `crates/bot/src/codex/login.rs`: `!codex login` / `!codex logout` (`Login`, `Waits`, texts).
- `crates/bot/src/backends/codex_turn.rs`: `Backends::run_codex_turn`, `codex_limits`,
  `codex_rate_limits`.
- `crates/common/src/process/program.rs`: `Program::Codex` (`ProgramInputs.codex_command`, else
  `codex` on PATH).
- Tests: `crates/bot/tests/backends.rs` `codex_*`, `codex_login.rs`, `codex_profile.rs`,
  `codex_app_server.rs`; fixtures `tests/fixtures/codex_app_server/`. Run:
  `cargo test -p bot --test all codex_`.

## Turn (`backends/codex_turn.rs`)
- Routing: `Backends::run` sends backend `codex` (`model_resolve::CODEX`) to `run_codex_turn`
  before the agy fall-through.
- argv: `codex [-c <override>]... app-server` (`codex::config::command_args`; one `-c` per
  `CODEX_CONFIG_OVERRIDES` entry, verbatim, blanks dropped).
- Spawn: `Backends.codex_spawn` (production `agy::acp::spawn_program(Program::Codex)`, log prefix
  `codex: app-server <event>`; tests `Backends::with_codex_spawn`). cwd = the thread's session dir;
  a ping uses a throwaway dir, removed after, no thread read/saved.
- Child env: `runner::cli_env` + `agy::extra_env` (lounge URL), minus `CODEX_WINDOWS_REGISTERED_CORE`
  in any case (`codex::child_env`). `CODEX_HOME` passes through.
- Order on the one process: `initialize` + `initialized`; `model/list` (all pages) when the store's
  `refresh_due()` (none cached or older than 1 h); `thread/resume` of `<session dir>/codex_thread.txt`
  else `thread/start` (`cwd`, `model?`, `sandbox`, `approvalPolicy`, `config`), new id saved;
  `turn/start` (`model?`, `effort?`) until `turn/completed` or `CODEX_TIMEOUT_MS` (then
  `turn/interrupt`, 10 s grace, kill); `account/rateLimits/read` (15 s watchdog) unless the
  process died or the turn timed out. Handshake watchdog `HANDSHAKE_LIMIT` 120 s.
- Effort: `profile::checked_effort` drops an effort the model's ladder lacks (WARN
  `codex: effort not listed by the model, dropped`; the CLI default applies).
- Usage: last `thread/tokenUsage/updated` `last` block onto the ledger row (backend `codex`;
  input = `inputTokens - cachedInputTokens`). No cost (subscription).
- Replies: completed = the joined non-commentary agent messages; empty = `⚠️ ChatGPT returned no
  reply`; `usageLimitExceeded` = `❌ ... usage limit reached — resets <t:N:R>` (reset of the window at
  100 %, from the same process's `account/rateLimits/read`); other failed status = `❌ ChatGPT error
  (<status>): <message>`; an auth-looking error (`auth|log in|sign in|unauthorized|401`) on a
  request, the turn or the exit stderr = `❌ ... needs a sign-in` + `!codex login` hint; timeout =
  `⏱️ ... (CODEX_TIMEOUT_MS)`; exit before completion = `❌ ... ended before answering:` + redacted
  stderr tail; missing exe = `RunError::NotFound` + `install_hint()` (names `CODEX_COMMAND`).
- No session box in the thread name (`thread_naming::NO_SESSION` = agy, grok, codex).

## Usage bars
- `Backends::codex_limits(backend)`: for backend `codex` only, the last turn's `RateLimits` as
  `claude::usage::Limits` (`five_hour` = `primary.usedPercent` rounded, `seven_day` = `secondary`,
  resets = `resetsAt`). Stored per bot process in `Backends.codex_limits` (latest turn wins).
- One resolver, two renderers: `card_meter(..).usage` (⏳ card) and `usage_limits` (summary card)
  both read it (test `codex_usage_bars_agree_on_both_cards`). `grok_limits` / `chatgpt_limits`
  (Anvil providers) unchanged.

## Models (`codex/profile.rs` `DbStore`)
- Fallback `MODELS` = the 8 ids of the recorded `model/list`
  (`handshake_account_models.jsonl`): `gpt-6.2-sol`, `gpt-6.2-astra`, `gpt-6.1-terra`,
  `gpt-6.1-sol`, `gpt-6-astra`, `gpt-6-sol` (`low..ultra`), `gpt-6-luna`, `gpt-5.6-luna`
  (`low..max`). The design said 10; the recording holds 8 (test
  `codex_profile_offline_models_match_the_recorded_list`).
- The turn's `model/list` registers unknown ids with their listed ladder (`listed_specs`) and
  replaces the table in CLI order (`discovered`); an empty list keeps the cache. Pick stored in
  `saengharness.db` `codex_profile` id 1.
- One resolver: `Models::new_thread_pick("codex")` / `resolve` (store > `CODEX_MODEL`; effort store
  > `CODEX_EFFORT`, else none). Dashboard select and job badge (`jobs::model_label("codex", ..)`)
  agree (test `codex_profile_listed_models_feed_the_select_and_the_badge_alike`).

## Sign-in (`codex/login.rs`)
- `!codex login`: on its own thread spawns `codex [-c ..] app-server` (cwd = home, no job id),
  `initialize`, `account/login/start {type: "chatgptDeviceCode"}` -> `{loginId, userCode,
  verificationUrl}`; posts URL + code (`prompt_text`, a normal message), then waits for
  `account/login/completed` (`success`), polling `account/read {refreshToken: false}` every 5 s (an
  `account` = signed in), up to `CODEX_LOGIN_TIMEOUT_S`; past it `account/login/cancel {loginId}` +
  timeout reply. The verdict posts on a spawned task. A second `!codex login` while one runs = busy.
- Fallback: `account/login/start` answering `-32601` spawns `codex [-c ..] login --device-auth` and
  scrapes URL + code (`grok::login::scrape`); exit 0 = signed in. After an exit in the prompt loop the CLI is killed and `grok::login::drain_reader` waits up to 500 ms for the `codex-login-out` thread before the final scrape (INFO `op=login.reader_drain`). Real wording unverified (no real
  sign-in is ever run from the dev machine; tests use scripted servers only).
- `!codex logout`: `codex [-c ..] logout`, reply done / `exit <n>` + tail.
- Parsed ahead of the shorthand (`dispatch::COMMANDS`); bare `!codex` / `!chatgpt` = backend switch.

## Config keys
- `CODEX_COMMAND` `""`: exe path; blank = `codex` on PATH.
- `CODEX_TIMEOUT_MS` 3600000 (floor 1000): one turn.
- `CODEX_MODEL` `""`, `CODEX_EFFORT` `""`: env default model / effort; blank = CLI default.
- `CODEX_SANDBOX` `"workspace-write"` (`read-only|workspace-write|danger-full-access`),
  `CODEX_APPROVAL_POLICY` `"never"`: sent on `thread/start` / `thread/resume`.
- `CODEX_WEB_SEARCH` `"live"` (`disabled`): thread `config.web_search`.
- `CODEX_DISABLED_FEATURES` `["image_generation","browser_use","computer_use","apps","sleep_tool"]`:
  `features.<name> = false` each in the thread `config`; `[]` = disable none. Kept on: `shell_tool`,
  `unified_exec`, `view_image`, `skill_search`, `multi_agent`, `hooks`, `plugins` (why: design
  [cli-tool-trimming](designs/cli-tool-trimming.md) T4). Test
  `codex_app_server::thread_config_from_default_disabled_features_drops_the_five`.
- `CODEX_CONFIG_OVERRIDES` `[]`: `-c key=value` each before `app-server` (also for login/logout).
- `CODEX_LOGIN_TIMEOUT_S` 600 (10..86400): wait for the device sign-in.

## Dispatch
- `dispatch::BACKENDS` / `backend_taxonomy::BACKENDS` end with `codex` / `("codex", "ChatGPT")`;
  `retired::KEYS` lost `codex`. `match_shorthand("chatgpt")` = `codex` (the `old` alias table).
- `lib.rs` rename/backfill SQL maps only `harness` -> `anvil` and `gemini` -> `agy`: no `codex`
  mapping, so stored rows with backend `codex` (if any) simply become live again.

## Log lines
`codex: turn start|turn done|turn failed|turn needs sign-in`, `codex: app-server spawned|process
ended|spawn failed|process done`, `codex: thread saved|thread save failed`, `codex: model/list
failed`, `codex: models discovered`, `codex: effort not listed by the model, dropped`, `codex: rate
limits read|rate limits read failed`, `codex: login started|login done|login failed (op=..)|login
refused|login start not served|login poll failed|login cancel failed|logout done|logout failed`,
`codex: profile set|profile set rejected|profile read failed|profile write failed`, plus the
client's `codex: app-server ...` lines (CX1). Never logged: prompt text, user code (only
`has_code`), URL query (host only).

## Live status (2026-12-05)
- No Discord smoke yet: `.dev/config.toml` absent, so `cargo xtask test-bot` cannot start. Unblock:
  the owner copies `config.toml` to `.dev/` with the test channel set, then one `!codex` turn.
- Feature trimming default done (2026-12-05, design [cli-tool-trimming](designs/cli-tool-trimming.md)
  T4): `CODEX_DISABLED_FEATURES` default drops 5 features ([config keys](#config-keys)).

## Runtime boundaries
Unmodified CLI through its app-server interface and its own sign-in; the bot never reads or copies
`$CODEX_HOME/auth.json` from this backend, never calls `chatgpt.com/backend-api` for it, no
account pool or rotation, never exposed as an OpenAI-compatible endpoint (note: the repo's terms
rule in `AGENTS.md` applies to Gemini/Antigravity only since 2026-12-09).
