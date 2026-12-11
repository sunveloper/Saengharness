# LLM client

- Where: `crates/common/src/llm.rs` + `crates/common/src/llm/{client,wire,response,error,guards,recovery,think}.rs`; integration tests `crates/common/tests/llm_stream.rs`.
- Callers: none yet; to come: M5 harness (the M4 memory observer was removed 2026-12-10).
- `common::llm` re-exports (submodules are private: this is the whole public API): `LlmClient`, `ClientConfig`, `CallOptions`, `GuardLimits`, `EventStream`; `ChatRequest`, `Message`, `ToolCall`, `ToolDef`, `ToolChoice`; `StreamEvent`, `Finish`, `FinishReason`, `Usage`, `CallUsage`, `LiveUsage`, `Generation`; `LlmError`, `ApiCallError`, `RetryReason`, `GuardTrip`, `TimeoutKind`; `RepetitionGuard`, `RepetitionConfig`, `RepetitionTrip`, `TripReason`, `ReasoningGuard`, `ReasoningTrip`; `Recovery`, `RecoverySource`, `StreamEnd`, `StreamFinishInfo`, `classify_stream_end`, `classify_thrown`, `classify_provider_error`; `ThinkTagStream`, `Segment`, `strip_think_scaffolding`, `history_leaks_think_tags`.
- `LlmError` Display: `Api(Box<ApiCallError>)` = `{message}`; `Transport{message, transient}` = `{message}`; `Retry{reason, errors}` = `Failed after {n} attempts. Last error: {last}` (`MaxRetriesExceeded`) or `Failed after {n} attempts with non-retryable error: '{last}'` (`ErrorNotRetryable`); `Guard(GuardTrip)` = `GuardTrip::message()`; `InvalidResponse(String)` = the text; `Body(serde_json::Error)` = `request body: {0}`; `Config(String)` = `invalid llm config: {0}`.
- Rule: the harness reaches a provider only through `LlmClient`; the key goes only in `ClientConfig::api_key` (Debug prints `<redacted>`), never in the URL (transport errors quote the URL).
- Design: [Harness](architecture.md#harness), [Testing](architecture.md#testing), [Open](architecture.md#open) 25, 32, [Plan](architecture.md#plan) M4, M5.

## Client (`client.rs`)
- `ClientConfig{url, api_key: Option<String>, model, extra_body: Option<Map<String, Value>>, headers: Vec<(String, String)>, guards: GuardLimits}`. Presets:
  - `openai_compatible(base_url, api_key: Option<String>, model) -> Result`, the only preset (M10.3 dropped `deepseek` / `llama_cpp`): base with one trailing `/`, then `chat/completions` (z.ai `https://api.z.ai/api/paas/v4` gives `https://api.z.ai/api/paas/v4/chat/completions`; DeepSeek `https://api.deepseek.com`; llama.cpp `http://host:18080/v1`). `None` or blank key = no auth header. No `extra_body` (llama no longer gets `timings_per_token`; its `CallUsage` comes from `usage`).
  - Unparsable base: `Config("url {base:?}: {error}")`.
- `LlmClient::new(config) -> Result<LlmClient, LlmError>`: checks the URL; an `extra_body` key in `RESERVED_BODY_KEYS` (`model`, `max_tokens`, `messages`, `tools`, `tool_choice`, `stream`, `stream_options`) = `Config("extra_body may not set {key:?}")`; a `headers` entry whose name or value is not a valid HTTP header = `Config("invalid header name|value ...")` (never a panic at request time); the harness reads them from `SAENGHARNESS_LLM_HEADERS` ([opencode-go](opencode-go.md)); User-Agent `saengharness/<crate version>`. `Clone` shares the connection pool. `extra_keys()` = the `extra_body` key names; `without_extra_body()` = a clone with none (M10.6 retry).
- `GuardLimits` defaults (design guards line): `enabled` true, `max_tokens` 131072, `request_timeout` 172800 s, `idle_timeout` 280 s, `reasoning_limit` 262144 chunks, `repetition` = `RepetitionConfig::default()`, `nonstream_max_tokens` 131072, `nonstream_timeout` 172800 s. `enabled: false` drops every guard, both timeouts and the default `max_tokens` (the body then carries `max_tokens` only from `CallOptions`); a hung connect or silent stream then waits forever.
- `CallOptions{max_tokens: Option<u32>, max_retries: u32}`, default `None` (= guard default) and 2.
- `stream(&request, options) -> EventStream` (`BoxStream<'static, Result<StreamEvent, LlmError>>`); an `Err` is always the last item (no `Finish` after it, so `StreamEnd.finish` stays `None`):
  1. Body `build_body(.., stream: true, extra_body)`; a serialize failure is the only item, `Err(Body)`.
  2. Clocks start at the `stream()` call, guards on only: overall deadline `request_timeout`, idle deadline `idle_timeout`. The request goes out at the first poll: poll right away.
  3. Connect: `with_retries(max_retries, send_once)` raced against both deadlines, retry sleeps included; success resets idle.
  4. Read: an SSE event named `ping` (`event: ping`) is a keepalive: it resets idle, counts in `keepalive_count`, and is never decoded (its `data: {}` has no `choices` and would decode to `ChunkError`). Every other event goes through `Decoder::decode`; a chunk that produced output (`active`) resets idle, `[DONE]` does not. cc-api sends the keepalive for Opus's silent thinking ([cc-api](cc-api.md#keepalive)); `: comment` lines never reach the client (the `eventsource-stream` parser drops them).
  5. Guards (on only), per event: `Reasoning` = `add_reasoning_chunk` + `repetition.feed` + `reasoning.check()`; `Text` = `mark_content_or_tool_call` + `feed`; `ToolCall` = `mark_content_or_tool_call` + `repetition.reset()`. The event is yielded first, then `Err(Guard(..))`.
  6. Deadlines win ties (`tokio::select! biased`: overall, idle, work): `Err(Guard(Timeout{kind: Overall | Idle, limit}))`.
  7. End of SSE: `Decoder::finish()` yields unfinished tool calls, then `Finish`.
- Logs: [Log lines](#log-lines). A trip is ERROR (webhook).
- `generate(&request, options) -> Result<Generation, LlmError>`: body without `stream`, `stream_options` or `extra_body`; default `max_tokens` = `nonstream_max_tokens`; `with_retries`; guards on = the whole call under `nonstream_timeout`, else `Guard(Timeout{NonstreamOverall, ..})` (logged, chunk count 0). Body read failure = `Api("Failed to process successful response: {chain}")` with the status.
- Attempt (`send_once`): POST JSON, `bearer_auth` only with a key, `headers` on every attempt (retries included).
  - Send failure = `Transport{message, transient}`: message = the error source chain joined by `: `; transient = io kind `ConnectionRefused` / `ConnectionReset` / `ConnectionAborted` / `BrokenPipe` / `TimedOut` / `UnexpectedEof`, a `TRANSIENT_MESSAGE_PATTERNS` match, `connection closed before message completed`, or `dns error` (hyper's failed lookup; 2026-10-29 job 28bf00ca died on its first one during a network blip, after 25 min of work; smoke S11.14).
  - Non-2xx = `Api`: `message` = error-schema `error.message`, else the canonical reason, else `HTTP {status}`; `response_body` = raw text; `retry-after-ms` / `retry-after` headers kept (`ApiCallError::with_retry_after`). A wait past `QUOTA_WAIT_SECS` (60 s; `retry-after-ms` first, then `retry-after` seconds; junk ignored) turns `is_retryable` OFF whatever the status (owner 2026-11-16: the bot's cc-api answers a capped account with 429 + the seconds to its reset, up to a week; the old retries waited 2+4+8 s for nothing and the recovery classifier then re-sent it). Tests `error::a_long_retry_after_makes_a_rate_limit_final`, `llm_stream::a_rate_limit_with_a_long_retry_after_is_not_retried`.
  - Mid-stream SSE failure: transport = the same `Transport` rule; else `InvalidResponse("invalid event stream: {e}")` (bad UTF-8, parser).
- Retry (`with_retries`, `retryWithExponentialBackoff`): retryable = `ApiCallError::is_retryable` or `Transport.transient`. `max_retries` 0 = the first error as-is. Not retryable: on try 1 the error as-is, later `Retry{ErrorNotRetryable, errors}`. Out of tries = `Retry{MaxRetriesExceeded, errors}` (default 3 attempts). Wait (`retry_delay_ms`, `getRetryDelayInMs`): `retry-after-ms` (float ms), else `retry-after` (seconds, or HTTP date minus now), used when >= 0 and (< 60000 ms or < backoff); else the backoff, 2000 ms doubling per retry.

## Request (`wire.rs`)
- `ChatRequest{messages, tools: Vec<ToolDef>, tool_choice: Option<ToolChoice>}` (`Default`). `Message`: `System(String)`, `User(String)`, `Assistant{text, reasoning, tool_calls: Vec<ToolCall>}`, `Tool{tool_call_id, content}`; serde `{"role":"user","content":...}` (harness session history). `ToolCall{id, name, arguments}` (serde too): `arguments` = raw JSON text, sent verbatim. `ToolDef{name, description: Option<String>, parameters: Value}`. `ToolChoice`: `Auto`, `None`, `Required`, `Tool(name)`.
- `build_body(request, model, max_tokens, stream, extra) -> Result<Vec<u8>, serde_json::Error>`: key order `model`, `max_tokens`, `messages`, `tools`, `tool_choice`, `stream`, `stream_options`, then `extra`; no tools = no `tools` and no `tool_choice`.
- `convert_messages` (`convert-to-openai-compatible-chat-messages.ts`; DeepSeek = `model.to_lowercase()` contains `deepseek`):
  - `User` = `[{"type":"text","text":…}]`.
  - An assistant right after an assistant merges into it: text appended, reasoning concatenated, calls extended.
  - `reasoning_content` = the message's own reasoning; else, on a message with tool calls, the last reasoning seen, or `""` for DeepSeek; else absent.
  - Then `drop_split_calls` (a call whose result sits only earlier is dropped; a call with no result anywhere stays) and `drop_orphan_results` (a result matching no call, once an assistant with calls precedes it, is dropped); DeepSeek 400s on either.
- Tool `parameters` through `inline_local_schema_refs` (`openai-compatible-prepare-tools.ts`): unwraps `jsonSchema`, inlines local `#/...` `$ref`s (RFC 6901; sibling keys override the target; missing target = the siblings or `{}`; a cycle = `{}`), strips `$defs` / `definitions`; remote refs stay.

## Response (`response.rs`)
- `StreamEvent`: `Reasoning(String)`, `Text(String)`, `ToolCall(ToolCall)`, `ChunkError(String)`, `LiveUsage(LiveUsage)`, `Finish(Finish{reason, usage, call_usage, response_id})`; `Finish::info()` = `StreamFinishInfo{finish_reason, has_usage}`.
- `Decoder::decode`, per SSE `data` (`doStream`):
  - `[DONE]` skipped. Invalid JSON = final `Err`, `JSON parsing failed: Text: {data}.\nError message: {e}`.
  - Error object = final `Err(Api)` (`error_chunk_to_api_error`, see Errors).
  - Schema mismatch = `ChunkError("Type validation failed: Value: {data}.\nError message: {e}")` and finish reason `Error`; the stream goes on.
  - First chunk `id` = `response_id`. Only `choices[0]`; its `finish_reason` overwrites when present.
  - `delta.reasoning_content`, else `delta.reasoning`, non-empty = `Reasoning`; non-empty `content` = `Text` (`<think>` tags pass through, see Think tags).
  - Tool calls keyed by `index` (u64): the first delta needs `function.name` (else final `Err` `Expected 'function.name' to be a string.`); no `id` = a generated 16-char `[0-9A-Za-z]`; argument fragments append; yielded once, as soon as the arguments parse as JSON; later deltas for it are ignored. `finish()` yields the rest in index order with raw arguments, then `Finish`.
- `FinishReason`: wire `stop`, `length`, `content_filter`, `tool_calls` / `function_call` (= `ToolCalls`), else `Unknown` (default); `Error` only from a schema mismatch. `as_str`: `stop`, `length`, `content-filter`, `tool-calls`, `error`, `unknown`.
- `Usage` (each `Option<u64>`): `input_tokens` = `prompt_tokens`, `output_tokens` = `completion_tokens`, `total_tokens`, `reasoning_tokens` = `completion_tokens_details.reasoning_tokens`, `cached_input_tokens` = `prompt_tokens_details.cached_tokens`. Each usage chunk overwrites; reasoning and cached keep their last value when absent. `has_any` = input, output or total present. Token numbers: finite, >= 0, fractions dropped.
- `CallUsage` (`model-provider.ts`, per-call usage for the harness), merged per chunk, newer field wins; `Finish.call_usage` is `None` unless input and output are known:
  - `input` = `usage.prompt_tokens`, else llama `timings.prompt_n`; `output` = `usage.completion_tokens`, else `timings.predicted_n`; `prompt_n` = `timings.prompt_n`.
  - Cache hit: `cache_hit` = `usage.prompt_cache_hit_tokens` (DeepSeek), else `usage.prompt_tokens_details.cached_tokens`.
  - Cache write: `cache_write` = `usage.prompt_tokens_details.cache_creation_tokens` (the bot's cc endpoint); part of `prompt_tokens`.
  - `tok_per_s` / `prompt_tok_per_s` = `timings.predicted_per_second` / `prompt_per_second`, finite, rounded to 0.1.
- `LiveUsage{input: Option<u64>, output: u64, tok_per_s}`: at most every `LIVE_USAGE_INTERVAL` (5 s; first window from the attempt's connect start), only once an output count is known; `input` = `timings.prompt_n + timings.cache_n`, else `CallUsage.input`.
- `Generation{text, reasoning, tool_calls, finish_reason, usage, call_usage, response_id}` (`parse_generation`, `doGenerate`): invalid JSON or schema = `Api("Invalid JSON response")` with body and status; no `choices` = `InvalidResponse("response has no choices")`.

## Errors (`error.rs`)
- `ApiCallError{message, url, status_code: Option<u16>, is_retryable, response_body, retry_after_ms, retry_after}` (AI SDK `APICallError`); `new` sets `is_retryable` for 408, 409, 429, >= 500; `with_retry_after(ms, secs)` clears it when the wait is past `QUOTA_WAIT_SECS` (60 s). Into `LlmError` via `From` (`?`).
- In-band error chunk, `error_chunk_to_api_error` (`streamErrorChunkToApiCallError`, schema `openai-compatible-error.ts`): message = `error.message`, else the serialized object (key insertion order like `JSON.stringify`: `common` enables serde_json `preserve_order`), plus ` [{metadata.provider_name or "Provider details"}: {metadata.raw, <= 1000 chars + "..."}]`; status from an integer `code` 0..=65535 or a 3-digit string `code`; `response_body` = `{"error":{…}}` keeping `type`, `param`, `code`, `metadata`, `message`.
- `is_transient_network()` (`isTransientNetworkError`, `common/src/util/error.ts`): `Transport.transient`; `Retry` when any inner error is; `Api` whose message contains a `TRANSIENT_MESSAGE_PATTERNS` entry (`socket connection was closed unexpectedly`, `fetch failed`, `failed to fetch`, `network connection was lost`).
- `is_auth()` (docs/designs/llm-auth-expired.md D1): `Api` with status 401/403, or a message / `response_body` containing `api key has expired`, `invalid api key`, `incorrect api key`, `invalid_api_key`, `unauthorized`, `authentication` (case-insensitive); `Retry` = its last error. Never retried, never transient (`is_transient_network` and `classify_provider_error` return false/`None`). The harness ends the run after one attempt; `harness::run::error_kind(message)` = `"auth"` and the CLI adds `output.kind = "auth"` to the `run_result` line; the bot (`auth_alert`) posts one notice per provider.
- `GuardTrip`: `Repetition(RepetitionTrip)`, `Reasoning(ReasoningTrip)`, `Timeout{kind: TimeoutKind, limit: Duration}` (`TimeoutKind::as_str` = `idle`, `overall`, `nonstream-overall`). `source()` = `RepeatGuard` / `ReasoningRunaway` / `Timeout`. `message()`:
  - repetition: `The response degenerated into a repeating loop and was stopped automatically.`
  - reasoning: `The model spent too long reasoning without producing an answer or tool call and was stopped automatically.`
  - idle: `Connection timed out: no data was received from the model provider for {span}, so the request was aborted.` + fetch-idle advice paragraphs (`{span}` = real limit: `5 minutes`, `2 seconds`, `300 ms`). Prefix = `IDLE_TIMEOUT_PREFIX` (re-exported from `common::llm`); the bot's idle retry matches it (`bot::harness::IDLE_TIMEOUT_MARK` aliases it). The guard speaks the fetch-idle text, not a "went silent" text: there is no runtime 5-minute fetch timeout behind the guard, so otherwise the bot retry never fires.
  - overall, nonstream-overall: `The request exceeded its time limit and was stopped automatically.`

## Guards (`guards.rs`)
- `RepetitionConfig` default: `identical_run_enabled` true, `run_length` 50, `low_diversity_enabled` false, `window` 200, `min_distinct` 5.
- `RepetitionGuard::new(config)`; `feed(chunk) -> Option<RepetitionTrip{reason, sample, chunk_count}>`: `IdenticalRun` = `run_length` equal chunks in a row; `LowDiversity` = a full `window` ring holding fewer than `min_distinct` distinct chunks. `sample` <= 100 chars + `…`. `reset()` at a tool call. `TripReason::as_str` = `identical-run` / `low-diversity`.
- `ReasoningGuard::new(limit)`: `add_reasoning_chunk` counts, `mark_content_or_tool_call` zeroes, `check()` = `ReasoningTrip{reasoning_chunk_count, limit}` once the count >= limit.

## Think tags (`think.rs`)
- For providers that stream reasoning inline in `content` (llama.cpp chat templates, Qwen, older DeepSeek). The client never applies it; the caller feeds each `Text` delta through it.
- `ThinkTagStream::new(implicit_open)`; `push(chunk) -> Vec<Segment>` (`Segment::Text` / `Segment::Reasoning`); a suffix that could start `<think>` / `</think>` is held for the next chunk.
  - `<think>` before any answer text opens a block; `<think>` after answer text counts as prose once `MID_PROSE_THINK_BUDGET_CHARS` (1000) pass unclosed.
  - `implicit_open` (the template already opened `<think>`, see `history_leaks_think_tags`): head text is held as reasoning until `</think>`, released as text past `IMPLICIT_OPEN_BUDGET_CHARS` (4000).
  - `disarm_implicit_open()`: native reasoning arrived; held text is released.
  - `flush(step_completed: bool)`: end of step; the caller passes true only for a completed step (clean finish, no recovery, no tool call, finish reason known and not `length`), and only then an unclosed head block becomes the answer. Idempotent.
- Budgets are UTF-16 code units; whitespace = ECMAScript `WhiteSpace` + `LineTerminator` (JS `trim()` / `\s`).
- `strip_think_scaffolding(text) -> String`: drops paired blocks, an unclosed block to the end and orphan closes; no trim.
- `history_leaks_think_tags(assistant_texts) -> bool`: an earlier answer has a bare `</think>` in its first 4000 + 8 units. Pass answer text only, never user text or reasoning.

## Recovery classifiers (`recovery.rs`)
- Decide only; the caller (M5 harness) runs the loop. `Recovery{source, message, delay: Option<Duration>, detail, status_code}`: `message` = the next user turn for the model.
- `RecoverySource`: `StreamInterrupted`, `OutputLimit`, `RepeatGuard`, `ReasoningRunaway`, `Timeout`, `ProviderError` (`as_str` kebab-case). `retry_cap(guards_enabled)` = continuations in a row: guards off `u32::MAX`; `RepeatGuard` / `ReasoningRunaway` / `Timeout` 0; `OutputLimit` 1 (`MAX_OUTPUT_LIMIT_RECOVERIES`); `StreamInterrupted` / `ProviderError` 3 (`MAX_RECOVERIES`). `is_retryable(guards_enabled)` = `retry_cap > 0`.
- `StreamEnd{aborted, finish, received_reasoning, yielded_text, yielded_tool_call}`: `observe` every event.
- `classify_stream_end(&end)` (`classifyStreamEnd`): aborted = `None`; no `Finish`, or `Unknown` without usage = `StreamInterrupted`; text or tool call yielded = `None`; `Length` = `OutputLimit` (`OUTPUT_LIMIT` text); reasoning only = `OutputLimit` (`REASONING_ONLY` text); else `None`.
- `classify_thrown(aborted, &err)` (`classifyThrownStreamRecovery`): not aborted and `err.is_transient_network()` = `StreamInterrupted`.
- `classify_provider_error(aborted, &err)` (`classifyProviderErrorRecovery`): `Api` only, where a `Retry{errors}` (exhausted `with_retries`) is judged by `errors.last()` (job 784974bf 2026-11-13: cc-api relayed 4 x 503 `credential validation failed`, the wrapped `Retry` was `None` here and the run died `Agent run error: Failed after 4 attempts`; now a `provider-error` recovery, S11.165); aborted, or a status with `!is_retryable` = `None`.
  - Status = `status_code`, else parsed from an `upstream_error`-typed body message `Upstream provider error (NNN)`. With a status: only 408, 429 (rate limited), 5xx. Without: body `code` `server_error` or `rate_limit_exceeded` (rate limited), or an `upstream_error` body; else `None`. cc-api / agy-api emit `upstream_error` for a transport
  failure or a stream cut mid-way (2026-10-31), so `upstream: error decoding response body` is retried like a 502 (test: `retryable_provider_errors_get_a_capped_delay`).
  - `delay` = `retry_after_ms`, else `retry_after` seconds, else its HTTP date (a past date = 0); a negative or unparsable number falls through to the next source; an empty header = 0 ms (JS `Number("")`); none = 1000 ms (2000 rate limited); capped at 10000 ms.
  - `detail` = the trimmed message, <= 500 chars (empty = `HTTP {status}` or `no reason given`); `message` = `The model provider reported an error while the response was streaming ({detail}), so the output above may be cut off mid-thought. Continue from where it left off (or start the step over if nothing useful arrived).`
- Model-facing texts (`STREAM_INTERRUPTED`, `OUTPUT_LIMIT`, `REASONING_ONLY`, `recovery.rs:11-13`) are fixed strings.

## Log lines
Only `client.rs` logs; the other `llm/*` files are pure.
- INFO `llm: stream` model, max_tokens, guards — `stream()` call.
- INFO `llm: stream done` ms, model, outcome=ok, metric=`llm_guard_healthy_completion`, reasoning_chunk_count, has_yielded_content, has_yielded_tool_call, keepalive_count — clean end (guards on or off).
- INFO `llm: stream done` keepalive_count, ms, model, outcome=error, error — any stream error item (guard trips included).
- ERROR `llm: guard tripped, request aborted` metric=`llm_guard_tripped`, guard (`RecoverySource::as_str`), trip, reasoning_chunk_count, keepalive_count, ms, model.
- INFO `llm: generate` model, ms, outcome ok|error, error.
- WARN `llm: api error body lost` status, error, reason — error response body unreadable; the status reason text is used.
- WARN `llm: retrying` attempt, max, wait_ms, error — before each backoff sleep in `with_retries`.

## Tests
- Run: `cargo test -p common --lib llm` (115 unit), `cargo test -p common --test all llm_stream::` (19, about 2 s), or all with `cargo xtask test` ([test](dev-scripts.md#test)). All pass; clippy `-D warnings` and `fmt --check` clean.
- Unit per file: `wire.rs` 33, `think.rs` 28, `response.rs` 17, `guards.rs` 16, `recovery.rs` 8, `error.rs` 7, `client.rs` 6. `client.rs` retry tests run on paused tokio time (`#[tokio::test(start_paused = true)]`): `retries_back_off_until_max_retries`, `non_retryable_errors_stop_the_retries`, `retries_honor_retry_after_and_transient_drops`; plus `retry_delay_follows_get_retry_delay_in_ms`, `presets_build_the_endpoint_urls`, `client_rejects_bad_config_and_redacts_the_key`.
- Integration `crates/common/tests/llm_stream.rs`: axum mock on 127.0.0.1 (`Reply::Full(status, headers, body)` / `Reply::Sse{frames, hang}` / `Reply::Paced(Vec<(delay, frame)>)`; records `Authorization` + body + headers as `Seen`). `healthy_stream_yields_reasoning_text_and_finish`, `extra_headers_ride_the_wire_on_stream_and_generate`, `guards_off_send_no_default_max_tokens`, `llama_preset_sends_timings_and_reads_them`, `stream_cut_without_finish_is_interrupted`, `split_tool_call_arrives_whole`, `in_band_rate_limit_is_a_provider_error`, `in_band_error_after_text_keeps_the_text`, `rate_limited_connect_is_retried_after_retry_after_ms`, `server_errors_exhaust_the_retries`, `client_error_is_not_retried`, `silent_stream_trips_the_idle_timeout`, `pings_keep_a_quiet_stream_alive`, `long_stream_trips_the_overall_timeout`, `repeated_chunks_trip_the_repetition_guard`, `generate_returns_the_whole_message`, `generate_trips_the_nonstream_timeout`, `dropped_connection_mid_stream_is_interrupted`, `refused_connect_is_a_transient_transport_error`.
- Not implemented: v2-compat finish-info cases (one `FinishReason` type here); `reasoning_details` (OpenRouter dropped); AI SDK 7 image-part serialization (`Message::User` is text-only); `promptAiSdkStream` orchestration (the recovery loop is M5).
- Untested: live providers (DeepSeek, z.ai, llama.cpp `timings` and cache counts; M5 smokes S5.x); the `tracing` log fields (no log capture); the `generate` body-read failure.

## Deviations from the AI SDK
- `extra_body` may not set a core body key (`Config` error): a stray key would silently override `model` / `messages` if it were spread last.
- One `ToolCall` event per complete call; no tool-input start / delta / end parts (nothing consumes partial input).
- An in-band error chunk ends the stream with `Err(Api)`; a missing `function.name` error drops the events decoded earlier in that chunk.
- Connect failures are `Transport`, retried only when transient (DNS and TLS failures are not, inferred); AI SDK marks every `fetch failed` with a cause retryable.
- Non-2xx fallback message: the canonical reason, not the wire status text (reqwest exposes none).
- `retry-after-ms` must parse fully as f64 (JS `parseFloat` takes a numeric prefix); `retry-after` dates only in `httpdate` formats (JS `Date.parse` takes more).
- `response_body` from an error chunk has sorted keys (serde_json without `preserve_order`).
- Truncations (repetition sample, recovery detail, error raw) count chars.
- serde error texts replace zod's inside `Type validation failed` / `JSON parsing failed`.

## Deviations from the design (unresolved)
- `<think>` routing: [Harness](architecture.md#harness) lists it among the client's wire rules; the client passes tags through as `Text` and exports `ThinkTagStream`. Decide in M5: harness step or client.
- Stream recovery <= 3 and the USAGE / `_LIVE` markers ([Harness](architecture.md#harness), [Plan](architecture.md#plan) M5): only the classifiers and the usage structs exist.
- Retry count: design "SDK retry ×2" = `CallOptions::max_retries` default 2; agent steps may want `maxRetries: 3`. Decide in M5.
- No config mapping: callers build `ClientConfig` / `GuardLimits`; nothing in `config.example.toml` yet.

## Open
- M4 memory observer: removed 2026-12-10.
- M5 harness: the recovery loop (<= 3 consecutive) and its give-up messages; stop sequences; tool-call argument repair (the end flush can yield invalid JSON); USAGE / `_LIVE` markers from `LiveUsage` and `Finish.call_usage`; cost and cache-debug logging; `[harness]` settings to `GuardLimits`.
- [Open](architecture.md#open) 32: llama context 120k vs 160k, measure in M5.
- [Open](architecture.md#open) 25: `llm` speaks OpenAI-compatible only, no Anthropic SSE.
- Dropped per design: OpenRouter (`reasoning_details` replay), Ollama, the hosted harness provider.

## Known failures
- None yet.

## Gotchas
- The idle clock runs while the caller holds an event: slow per-event work counts as silence (280 s).
- No connect timeout of its own: a hung connect ends at idle or overall.
- Guard trips are final: `with_retries` never retries them; `RecoverySource::retry_cap(true)` is 0 for them. An output-limit step gets exactly one continuation.
- `extra_body` reaches stream bodies only: llama `generate` sends no `timings_per_token`, so its `CallUsage` comes from `usage` alone.
- `Cargo.lock`: `m1/llm` adds 195 and drops 13 `[[package]]` entries (reqwest, rustls, axum, eventsource-stream, httpdate); on a merge conflict take either side, then `cargo check`.
- Maintenance: change `crates/common/src/llm*`, `crates/common/tests/llm_stream.rs` and this page in the same commit (symbols, defaults, constants, log strings, model-facing texts, test names and counts); recheck both Deviations lists when M4 / M5 wire the client; every fixed failure gets a Known failures entry.
