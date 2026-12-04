# cc-api — Claude Code account behind a local OpenAI-compatible API

`bot::cc_api` serves `POST /v1/chat/completions` (streaming and one-shot) and `GET /v1/models` on
the memory-API socket (`SAENGHARNESS_LOUNGE_PORT`, `docs/memory-api.md`), spending a **Claude account's OAuth
token** (the calling thread's pinned account, [Account and token](#account-and-token)) the way a real Claude Code CLI would. A harness profile then reaches it as
a plain OpenAI provider. The plain API-key variant is [claude-api](claude-api.md).

Based on OmniRoute `6874a5c4` — `open-sse/services/claudeCodeCCH.ts`,
`open-sse/executors/claudeIdentity.ts`, `open-sse/services/claudeCodeToolRemapper.ts`,
`open-sse/translator/{request/openai-to-claude,response/claude-to-openai}.ts`,
`open-sse/services/tokenRefresh/providers/claudeOAuth.ts`, plus the request prelude in
`open-sse/executors/base.ts` (lines ~1150–1460).

**Risk, accepted by the owner:** Anthropic's terms expect Claude Code traffic from Claude Code
itself; sending this identity from another client can get the account suspended. Enabled by default
since 2026-10-27 (owner decision); set `claude_code_api = false` to turn it off.

## Enable

```toml
[saengharness]
claude_code_api = true    # false = do not serve the routes
lounge_port = 8766        # MUST be pinned: 0 = OS-picked, and then no profile can find the endpoint
```

Key: `keys::SAENGHARNESS_CLAUDE_CODE_API` (`common/config/keys.rs`, generated from
`config.example.toml`). The routes share the memory-API socket
(`docs/memory-api.md`), so the port the profile names is `lounge_port`; with `lounge_port = 0` (the
shipped default) the server binds a random free port on every boot and `[provider_cc] base_url`
points at nothing. Wire the endpoint into a harness profile:

```toml
[provider_cc]
base_url = "http://127.0.0.1:8766/v1"
api_key = ""            # harness turns replace it with the thread key; the account token is the credential

[profile_cc]
provider = "cc"
model = "claude-opus-5-5"
context_tokens = 256000
max_output_tokens = 128000
```

`api_key` may be any non-empty string when the client insists on one; the endpoint never checks
it, only reads a thread key from it.

`max_tokens` (`request.rs`): caller's `max_tokens` / `max_completion_tokens`, absent =
`DEFAULT_MAX_TOKENS` 32000, always clamped to `MAX_OUTPUT_CAP` 128000. 2026-10-27: a cc profile
without `max_output_tokens` sent the harness fallback 131072 and got 400
`max_tokens: 131072 > 128000` (confirmed); the clamp fixes every caller, not only the harness.

## Routes

| Route | Notes |
| --- | --- |
| `POST /v1/chat/completions` | OpenAI body in, OpenAI chunks out (`stream: true`) or one completion. Tools, images (data-URL) and tool results are converted both ways. |
| `POST /v1/web_search` | `{query, allowed_domains?, blocked_domains?}` -> `{results: [{title, url, snippet}]}`: one non-stream Messages call on `claude-haiku-5-5` with server tool `web_search_20250305` (`max_uses` 1, `allowed_callers: ["direct"]`, `tool_choice` any); `allowed_domains` wins when both are sent (Anthropic 400s on both). `snippet` = `page age: <age>` or empty (the excerpt is encrypted). Search error block = 502 `web search error: <code>`. Logs INFO `cc-api: web search done` results, ms; WARN `cc-api: web search failed`. Caller: harness `web_search` ([harness](harness.md#web_search)). |
| `GET /v1/models` | `api_id` of every `claude::profile::CLAUDE_MODEL_CHOICES` row (the dashboard model table): `claude-fable-5-1`, `claude-opus-5-5`, `claude-sonnet-5-5`, `claude-haiku-5-5`. New model: edit that table only. |

Guard: the `Host` header must be `127.0.0.1:<port>` or `localhost:<port>` (the bot's own harness);
anything else is 403. No bearer check — the port is loopback-only.

Rate limits (2026-10-30): with `Api::with_usage(fetcher)` (wiring passes the boot `UsageFetcher`)
every upstream answer's `anthropic-ratelimit-unified-{5h,7d}-utilization` (fraction) and `-reset`
(epoch s) are recorded as the account's `five_hour` / `seven_day` (`rate_limit_windows`,
`UsageFetcher::record_turn` under the account's token), so the ⏳ card and failover see each turn's
5h/7d without a usage API call.

Usage: `prompt_tokens` = Anthropic `input_tokens + cache_read_input_tokens +
cache_creation_input_tokens` (the whole prompt; the write part was missing before 2026-10-30),
`prompt_tokens_details.cached_tokens` = cache read, `.cache_creation_tokens` = cache write.

Errors are OpenAI-shaped: `{"error": {"message", "type"}}`. 400 body/model, 401 no usable
`.credentials.json`, 502 token refresh or upstream failure, otherwise the upstream status verbatim.

Upstream transport failures carry `type: "upstream_error"` (2026-10-31): the `send()` failure (502,
`upstream: <err>`) and the in-band chunk `data: {"error": {"message": "upstream: <err>", "type":
"upstream_error"}}` when the SSE body breaks mid-stream (reqwest `error decoding response body`).
Symptom: sub agents ended with `Agent run error: upstream: error decoding response body` (exit 4).
Root cause: the chunk had `type: "api_error"` and no status, which
[`classify_provider_error`](llm.md#recovery-classifiers-recoveryrs) does not retry; `upstream_error` is retried like a 502.
Tests: `cc_api::tests::a_stream_cut_midway_and_a_dead_upstream_report_upstream_error` (raw TCP stub
that closes without the terminating chunk); smoke `smoke_cc_api_cut_stream` (real routes + a real
`harness run` that retries past a cut stream).

Stop reason (2026-11-04): every `message_delta` that carries a `stop_reason` logs INFO `cc-api:
stream stop` with `reason` and `details` (`stop_details` as one compact JSON line, <= 300 chars,
`-` when absent; read at the event's top level and inside `delta`, `stream::stop_notice`).
Anthropic's streaming safety refusals arrive as **200** with `stop_reason: "refusal"`,
`stop_details{category, explanation}`, usage billed and no content
([handle-streaming-refusals](https://platform.claude.com/docs/en/test-and-evaluate/strengthen-guardrails/handle-streaming-refusals)).
`finish_reason` becomes `content_filter`, which `classify_stream_end` ([llm](llm.md#recovery-classifiers-recoveryrs))
ignores, so the harness ends the turn with an empty answer and the bot posts `⚠️ Harness
ไม่ส่งข้อความอะไรกลับมา` — the reason was invisible in every log until this line existed.
Case: thread `TH07` (repo `OtherRepo`), job `54aa2bde`, 13:57 — a resumed turn in the
middle of XignCode/private-server recon: 32.7 s, input 99,399 (cache read 98,982), **2,718 output
tokens billed**, zero content, zero tool call, no guard trip, no rollover, child exit 0; job
`c7c5d40d` in the same thread 21 min earlier ended the same way. Confirmed: a 200 turn with usage
and no content; not yet confirmed for those two jobs that the reason was a refusal (no build
logged it then). Not every empty answer is a refusal: job `de86fa2d` the same day carried
`prefix_tokens=206125`, i.e. the context window (`finish_reason: length`). Test
`cc_api::stream::tests::stop_notice_names_the_reason_and_carries_the_refusal_details`, smoke
`smoke_cc_api_stop_reason`.

### Body cap

- `MAX_BODY_BYTES` = 128 MB (`mod.rs`, `pub`; agy-api reuses it) = Anthropic's own Messages
  limit (`413 request_too_large` above it; Bedrock 20 MB, Vertex 30 MB). Axum's
  `DefaultBodyLimit` refuses a bigger body before `chat` runs: no `cc-api: account picked` line.
- Why (job 09bdfabf, 2026-11-04, fixed): symptom `⚠️ Harness error: Agent run error: Payload
  Too Large` on every turn of one thread, 5-7 ms after the request, the rollover handoff too.
  Root cause (confirmed): the cap was 8 MiB; a harness history resends every screenshot each call
  (`read_files` image, base64 <= 1 MiB each) and 16 of them made a 7.9 MB session. Rollover
  counts tokens (an image = 1600), so it never fired. Fix: this cap + the harness image trim
  ([harness images](harness.md#images)).
- Tests: `cc_api::tests::a_body_over_the_old_8_mib_cap_reaches_upstream` (9 MiB body, 200); smoke
  `smoke_harness_images` (S11.124-S11.126: a 9.4 MB body reaches live Claude). The agy-api twin
  left with the Gemini retirement (2026-12-02).

### Keepalive

- Every upstream SSE event that translates to no OpenAI chunk goes out as `event: ping\ndata: {}`
  (`api_proxy::relay::Events`, const `api_proxy::PING`; [api-proxy](api-proxy.md#relay)). The harness client resets its idle clock on it and
  never decodes it ([llm](llm.md#client-clientrs) step 4; `keepalive_count` in `llm: stream done`).
- Why (jobs 9b62a48a / 17231091, 2026-11-04, fixed): symptom `⚠️ Harness error: Connection timed
  out: no data was received from the model provider for 280 seconds` on profile `cc` / Opus 5.5
  after ⚡ effort went `max`; the retry tripped again (`timed_out_again=true`). Root cause
  (confirmed live): Opus thinks with `display: omitted`, so upstream sends one `ping` plus an empty
  `thinking_delta` (`"thinking":""`, `estimated_tokens`) every 1-2 s for minutes; `Translator`
  turned neither into a chunk, the harness saw silence and its idle guard (280 s) cut a healthy
  call. Log stats: medium = longest Opus call 125 s; max = 268 calls up to 272 s plus 4 idle trips.
- Live (S11.127, Opus `max`): before the fix one ping at 1.2 s then 118.9 s of silence; after,
  46 keepalives in 48.6 s, longest silence 1.7 s.
- Still cut: a truly silent upstream (harness idle 280 s, unchanged; cc-api's own idle below).
- Upstream timeout is idle, not total (2026-11-05): `UPSTREAM_IDLE` (300 s, `mod.rs`) on the
  answer headers and on each body chunk (`api_proxy::next_chunk`, shared by every proxy); a stream has no total
  cap. Non-stream calls keep `NONSTREAM_TIMEOUT` (600 s whole request). A stall ends as the
  in-band `upstream: no data from upstream for 300 s` (`upstream_error`, retried) + WARN
  `op=cc_api.chat api-proxy: upstream stream broke`.
- Why (job 79723017, thread `TH06`, 2026-11-05, fixed): symptom in the harness
  thinking `⚠️ The model provider reported an error while the response was streaming (upstream:
  error decoding response body)`; log `llm: stream done keepalive_count=479 ms=600007
  outcome=error`. Root cause (confirmed): the upstream request carried reqwest `.timeout(600 s)`,
  a total deadline that also covers the body, so an Opus `max` call still thinking (keepalives
  every 1-2 s) was cut at exactly 10 min; the harness recovery (`MAX_RECOVERIES` 3) retried it,
  re-paying the thinking. Lesson: never put a total `.timeout` on a streaming request; bound
  idle time per chunk.
- Tests: `cc_api::tests::a_streaming_turn_goes_out_as_a_cli_request_and_comes_back_as_openai_chunks`
  (the `ping` and the thinking beat each reach the client as `event: ping`); smoke
  `smoke_cc_api_keepalive` (S11.127). Idle timeout:
  `cc_api::tests::a_long_beating_stream_finishes_and_a_silent_one_ends_after_the_idle_window`,
  smoke `smoke_cc_api_idle` (S11.129).

## Account and token

- The account dir is `AccountDir::dir(thread)` (`cc_api/mod.rs`, implemented by `Accounts`):
  - Thread key `Authorization: Bearer saengharness-thread-<channel id>` (`cc_api::thread_key`) bills
    `Accounts::thread_dir(channel)`: the thread's pin in `claude_account_pin` (shared with the
    claude backend, [claude-accounts](claude-accounts.md)), pinned on first use to
    `effective_dir()` = the account the dashboard shows for new threads (override included). A
    later dashboard switch does not move a pinned thread (owner, 2026-10-26).
  - Lost pin / capped pin (2026-10-27): as the claude backend, through `Refusal` (`message`, `status`, `retry_after_secs`): lost = `Refusal::gone` = 400 `invalid_request_error` `account_gone_text`, no upstream call; a moved thread fails back home; over cap = `Refusal::capped` = **429** `rate_limit_error` `cap_text` (window + reset date) with `retry-after` = whole seconds to the capped window's reset (none when the payload has no `resets_at` or it lies in the past), no silent move (owner 2026-11-04; [claude-accounts](claude-accounts.md#thread-failover)). Owner 2026-11-16: the cap used to be a 400 like a lost pin, and the harness reads a 400 on a profile with an effort as a possibly unsupported `reasoning_effort` (`run::optional_features`), so every such reply led with `cc: reasoning_effort not supported (HTTP 400)` ([incident](claude-accounts.md#incident-2026-11-16-continue-died-in-150-ms-on-two-threads-7-day-cap-read-as-5-hour)). On the 429 the harness guesses nothing, and `common::llm` stops retrying a `retry-after` past a minute ([llm](llm.md)), so the turn ends in one request with the cap text. A harness rollover on a thread at its cap does not reach here at all ([runner](runner.md#backends), cap guard). Tests `cc_api::tests::a_refused_account_and_a_dead_upstream_are_reported` (429 + header on both routes, 400 for a lost pin), `claude_main_account::cc_api_cap_refusal_carries_the_seconds_to_the_reset`, `harness/agent_loop::a_long_rate_limit_is_neither_a_feature_guess_nor_retried`; smoke S11.175 step 3.
  - No/other key bills `effective_dir()`.
- Harness turns send the thread key only when the provider `base_url` is this bot's cc-api
  (`Backends::on_cc_api` -> `cc_api::serves`, `harness_turn::profile_env`), except the pre-open
  ping (`is_ping`): it runs on the parent channel, so it sends no key and bills `effective_dir`;
  any other provider
  keeps its own `api_key`. The same test adds the billed account (`thread_account`, no pin) and
  its 5h / 7d limit lines to the job summary card ([jobs](jobs.md#job-summary)).
- Log: INFO `cc-api: account picked` with `thread`, `account`.
- Incident (2026-10-27, fixed): symptom `❌ ไม่สามารถสร้าง thread ได้ เพราะเชื่อมต่อ Harness ไม่สำเร็จ`
  + 429 `rate_limit_error` on every new harness `cc` thread while the dashboard showed a free
  account. Cause (confirmed, log): `explorer: ping before thread ... target=<main channel>` ->
  `cc-api: account picked thread=Some(<main channel>) account=.claude-2`: the ping sent the
  thread key of the parent channel, whose own pin (`claude-account: thread pinned
  channel=<main> account=.claude-2 reason=manual`, written by the first such ping itself on
  2026-10-26 22:52:05 via `thread_dir` while `.claude-2` was the default; corrected 2026-10-27, it
  was first recorded as an old `!account`) won over the later dashboard pick `.claude`; `.claude-2` was rate limited. Fix: `harness_turn.rs` sends
  the thread key only when `on_cc_api && !ping` (test `backends::harness_cc_ping_sends_no_thread_key`,
  smoke S10.25). Lesson: a request on behalf of a thread not yet created must not key on its parent.
- Incident (2026-10-26, fixed): symptom 429 `rate_limit_error` on a harness `cc` thread while the
  dashboard showed `.claude`. Cause (confirmed, log `cc-api: upstream refused the turn status=429`):
  cc-api billed `get_main_dir()` = `.claude-2` at 101% 5h usage; the dashboard switch over the cap
  only set an override, which cc-api ignored. Lesson: account pickers read `effective_dir` /
  `thread_dir`, never `get_main_dir`.
- Credentials: `<dir>/.credentials.json` → `claudeAiOauth.{accessToken,refreshToken,expiresAt}`
  (`token::read`).
- Refreshed when `expiresAt - now <= 5 min` (`token::fresh`): `POST
  https://api.anthropic.com/v1/oauth/token`, form-urlencoded, `client_id
  9d1c250a-e61b-44d9-88ed-5944d1962f5e`, `anthropic-beta: oauth-2025-04-20`. The new tokens are
  merged back into the same file (other keys preserved, temp file renamed into place) so the CLI
  keeps working.
- Refresh token rotation: if the CLI refreshes at the same time, one side wins and the other gets
  `invalid_grant`. Then the dir needs a fresh login (`!account` panel) — the endpoint answers 401.

## Wire identity (what the disguise is)

Every request carries, in the CLI's own field order (`cliFingerprints.ts`):

- `system[0]` = `x-anthropic-billing-header: cc_version=2.1.280.1e2; cc_entrypoint=cli; cch=<token>;`
- `system[1]` = `You are Claude Code, Anthropic's official CLI for Claude.` then the caller's system
  text as further blocks.
- `metadata.user_id` = `{"device_id","account_uuid","session_id"}` (random per process, never
  derived from the token), the same session id as `X-Claude-Code-Session-Id`.
- `anthropic-beta` derived from the request shape (`identity::beta_flags`): `oauth-2025-04-20`
  always, `claude-code-20250219` + advisor/extended-cache flags with tools, `context-1m-*` only for
  non-native-1M Opus, `advanced-tool-use`/`effort` only for Opus/Sonnet.
- Headers: `x-app: cli`, `User-Agent: claude-cli/2.1.280 (external, cli)`, `anthropic-version:
  2023-06-01`, `X-Stainless-*`, `Authorization: Bearer sk-ant-oat…` (no `x-api-key`).
- **CCH**: `xxHash64(serialized body, seed 0x6e52736ac806831e) & 0xFFFFF`, 5 lowercase hex digits,
  swapped into the placeholder. `cch.rs` implements xxHash64 locally (no new crate) and pins it to
  reference vectors.
- **Tool-name cloak** (`identity::cloak`): Anthropic fingerprints third-party harnesses by tool
  names and refuses an agent-shaped snake_case set with a misleading `400 out of extra usage`. Any
  name that does not already look like a Claude Code tool becomes PascalCase
  (`read_files`→`Read`, `run_terminal_command`→`Bash`, `write_todos`→`TodoWrite`, a collision
  takes a numeric suffix), `mcp__*` and real built-in names are left alone, and the alias → original
  map restores the caller's names in the tool calls that come back.
- **Cache breakpoints** (`request.rs`, 2026-10-29): the body carries the CLI's
  `cache_control: {"type":"ephemeral"}` on the last tool, the last system block and the last
  content block of the last message (3 of Anthropic's 4). Without them the API re-bills the whole
  conversation as fresh input on every call of a turn (job 862b45e1: 7.3M input, 727k cache read
  over 58 calls); with them the next call reads the prefix back at ~10% of the input price. Live
  check: `smoke_cc_api_cache_breakpoints` (`tests/smoke_cc_api.rs`).

Versions are pins captured from the shipped CLI: bump `CLIENT_VERSION`/`BUILD_REVISION`/
`SDK_VERSION`/`RUNTIME_VERSION` in `identity.rs` together, and re-check the beta list when the CLI
adds one.

Not sent (deliberate): `thinking`/`context_management`. The harness protocol has no thinking
field, and Anthropic rejects `thinking` together with a forced `tool_choice`. Reasoning deltas are
still translated if upstream emits them. Opus 5.5 thinks anyway (adaptive, `display: omitted`):
its empty thinking deltas reach the harness as keepalives ([Keepalive](#keepalive)).

## Effort

- OpenAI `reasoning_effort` (the harness sends the profile's `effort`, [harness](harness.md#providers))
  becomes `output_config: {"effort": <level>}` (`request.rs` `effort_value`, `EFFORTS`).
- Allowed: `low`, `medium`, `high`, `xhigh`, `max`. Missing = no `output_config` (API default).
- Anything else (`minimal`, `none`, `""`, a number) is dropped, never forwarded: WARN
  `cc-api: reasoning_effort dropped` with fields `effort`, `reason = "not one of
  low|medium|high|xhigh|max"`.
- Position: CLI order, after `temperature`, before `stream`; built before `identity::cloak` and
  `cch::sign`. Beta `effort-2025-11-24` unchanged (`identity::beta_flags`, Opus/Sonnet only).
- No fallback disables thinking. Set from Discord: dashboard ⚡ select on backend `anvil`
  ([dashboard](dashboard.md)).

## Verification

- Unit tests (no network): `cargo test -p bot --lib cc_api` — CCH golden vectors, field order,
  beta selection, cloak, message/tool/image conversion, SSE split-event and split-UTF-8 parsing,
  stop-reason map, credential read/refresh/write, and three end-to-end handler tests against a
  stub upstream on a loopback port.
- Live smoke (real account, real Anthropic): `cargo test --test all smoke_cc_api:: -- --ignored
  --nocapture`. Effort only (S10.23, `low` then `high`, both 200 + text):
  `cargo test --test all smoke_cc_api::smoke_cc_api_reasoning_effort -- --ignored --nocapture`.
  Thread key reaches the resolver (S10.24):
  `cargo test --test all smoke_cc_api::smoke_cc_api_thread_account -- --ignored --nocapture`.
- Web search (S11.2 part 1, live account, 4.9 s, docs.rs hits only):
  `cargo test --test all smoke_cc_api::smoke_cc_api_web_search -- --ignored --nocapture`;
  unit `cargo test -p bot --lib cc_api::search`.
- Keepalive (S11.127): `cargo test --test all smoke_cc_api_keepalive:: -- --ignored --nocapture`
  (stub upstream + real `harness run` at idle 2 s, then one live Opus `max` turn).
- Upstream idle (S11.129): `cargo test --test all smoke_cc_api_idle:: -- --ignored --nocapture`.
- Body cap + image trim (S11.124-S11.126): `cargo test --test all smoke_harness_images:: --
  --ignored --nocapture` (stub upstream, then two live Haiku turns).
- Live harness smoke (S10.20, profile `cc` defaults through an in-process endpoint, ping/pong):
  `cargo test --test all smoke_harness_providers::the_cc_profile -- --ignored --nocapture`;
  the same test then unsets `max_output_tokens` (S10.26, 131072 clamped, still `PONG`).
- Dashboard ⚡ effort select (harness): live S10.8 `smoke_profiles`. Not drivable here: a real
  client click on it.
- Stop reason / refusal (S11.139, stub upstream, 0.5 s):
  `cargo test --test all smoke_cc_api_stop_reason:: -- --ignored --nocapture`; unit
  `cargo test -p bot --lib cc_api::stream::tests::stop_notice`.

## Files

| File | Derived from | Holds |
| --- | --- | --- |
| `cc_api/cch.rs` | `claudeCodeCCH.ts` | xxHash64, 5-hex token, placeholder swap |
| `cc_api/identity.rs` | `claudeIdentity.ts`, `claudeCodeToolRemapper.ts`, `base.ts` prelude | versions, sentinel, betas, headers, session ids, tool cloak |
| `cc_api/request.rs` | `request/openai-to-claude.ts` | OpenAI body → Anthropic body in CLI order |
| `cc_api/stream.rs` | `response/claude-to-openai.ts` | Anthropic SSE/JSON → OpenAI chunks/completion, SSE parser |
| `cc_api/token.rs` | `tokenRefresh/providers/claudeOAuth.ts` | credentials read, expiry, refresh, write-back |
| `cc_api/mod.rs` | `base.ts` dispatch, `default.ts` executor | routes, guard, token cache, upstream call, streaming, keepalive |
| `cc_api/search.rs` | (new) | `/v1/web_search` body + result flattening, harness `web_search` env |
