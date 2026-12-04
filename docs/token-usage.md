# Token usage + cost

Per-turn token ledger and cost per backend/model/effort/thread. Pricing and cost logic adapted
from ccusage `b40f511` (MIT, [third-party notices](third-party-notices.md)). Plan + status:
[done-log](done-log.md) section "Token usage ledger".

## Pricing — `common::usage::pricing`
- Table: `crates/common/src/usage/models-dev-pricing.json` = ccusage's models.dev snapshot,
  upstream shape (`{model: {cost: {input, output, cache_read?, cache_write?, tiers?}, exactOnly?}}`,
  USD per 1M), embedded via `include_str!`, parsed once (`PricingMap::embedded()`).
  Refresh: copy the file from ccusage `rust/crates/ccusage-pricing-snapshots/src/`; nothing else.
- Load rules (ccusage): keys with `/` `@` `:` skipped (provider-scoped); entry needs `input` and
  `output`, not both 0; missing `cache_write` = input x 1.25, missing `cache_read` = input x 0.1;
  lowest `tiers[].tier.type == "context"` band = `*_above` rates + `long_context_threshold`.
- `PricingMap::find(model)`, case-insensitive (Saengharness: `GLM-5.3-Flash`):
  1. exact key, then the key with `-YYYYMMDD` / `-YYYY-MM-DD` stripped (Saengharness: no LiteLLM
     table, and models.dev marks `claude-opus-5-5` etc. `exactOnly`);
  2. an `exactOnly` key in any `.`/`@`/`-` spelling;
  3. fuzzy: longest non-`exactOnly` key found at non-alphanumeric boundaries in the model (or
     vice versa), `.`/`@` normalized to `-`; a key ending in a digit never matches a
     `-<digits>`/`.<digits>` version suffix except an 8-digit date (`claude-opus-4` does not
     price `claude-opus-4-9`).
- Not implemented (no Saengharness model uses them): LiteLLM table, live models.dev fetch, fast/flex
  multipliers, ccusage aliases, find cache.
- Overrides: `[pricing_<name>]` in `config.toml` ([config](config.md#price-overrides-pricingrs));
  one with `provider` prices that provider only (`PricingMap::price_for`, 2026-11-14);
  `common::config::pricing::read(path)?.price(model)` = override, then embedded. Not
  `[pricing.<model>]`: a nested table fails `config::file::flatten` and key generation.
- Gotcha (confirmed 2026-10-26): `glm-5.3*` keys are `exactOnly` in models.dev, so `GLM-5.3`
  with no override priced at another key (output 1.25e-6, not 4.4e-6); `[pricing_glm53]` fixes
  it. Any `exactOnly` model the harness runs needs its own `[pricing_*]` section.
- DeepSeek (Anvil step 4, 2026-11-05): `deepseek-flash` is `exactOnly` too; `[pricing_deepseekflash]`
  prices it (0.15 / 0.6 / cache read 0.003, cache write 0), `[pricing_deepseekpro]` prices
  `deepseek-v4-pro`. Rows before the id move keep `deepseek-v4-flash` ([config](config.md#deepseek-flash-id)).

## Cost — `common::usage::cost`
- `cost_usd(&Tokens, &Pricing)`; `Tokens { input (uncached), output, cache_read,
  cache_write_5m, cache_write_1h }`.
- 1h cache write = input rate x 2. With `long_context_threshold`: context = input + cache_read +
  both cache writes; above it the whole request bills at `*_above` rates. Else `tiered_cost`:
  marginal `*_above` above 200K per bucket.
- Claude CLI check: `usage.cache_creation.ephemeral_{5m,1h}_input_tokens` priced this way equals
  the CLI's `total_cost_usd` (smoke S9.32: haiku turn 0.00638187 both).

## Cache write (owner 2026-11-21)
An Anvil turn's cache-write figure has exactly one wire source:
`usage.prompt_tokens_details.cache_creation_tokens` (`common::llm::response::CallUsage::read`).
Only the bot's own routes synthesize it — `cc_api::stream::Translator::usage` (the `cc` and
`claude_api` providers, from Anthropic's `cache_creation_input_tokens`) and
`chatgpt_api::stream::usage_of` (from the Responses API's `cache_write_tokens`). Every hosted
OpenAI-compatible provider the other Anvil profiles run reports the cache *read* counter only
(`prompt_cache_hit_tokens`, `prompt_tokens_details.cached_tokens`, llama.cpp `timings.cache_n`):
its prompt-cache write is implicit and billed as ordinary input — DeepSeek reports
`prompt_cache_miss_tokens`, which are the fresh part of `prompt_tokens` and stay in the card's
`⬆️🔥` bucket at the input rate (`[pricing_deepseek*]` sets `cache_write = 0`). Recorded real
DeepSeek marker (M5.5, [done-log](done-log.md)): `SAENGHARNESS_USAGE {"input":70,"output":42,"cache_hit":0}`
— `cache_hit` and no `cache_write` key at all. So nothing is dropped between the wire and the
card: `usage_line` -> `usage_totals` -> `TurnUsage`/`TurnStats` -> `token_lines` pass an absent
counter through as 0.
- What was wrong was the *display*: `token_lines` dropped a zero cache part, so "the provider
  sends no counter" and "this turn wrote nothing" looked identical, and a card with no
  `⬆️💾` read as a bug. Now `⬆️🔥 3.8k · ⬆️💾 —`: an em dash means no counter arrived (the wire
  has no "reported 0" state either — every route emits the field only when it is non-zero).
  The read part keeps dropping at 0. Tests: `job_summary::a_card_without_a_write_counter_says_so_and_the_rate_needs_a_clock`,
  `progress_harness::the_token_lines_say_when_no_cache_write_counter_arrived`,
  `response::tests::a_deepseek_usage_body_reports_no_cache_write` (the wire fact); smoke S11.24.
- A `cache_write` that does arrive is priced at the 5m rate (`TurnUsage::from_harness`; the cc
  endpoint sets no ttl) and lands in `turn_usage.cache_write_5m`. ChatGPT's write TTLs are 30 m /
  12 h and only logged.
- Rate line: the cards' `⚡ <n> tok/s` is `summary::tokens_per_sec(output, secs)` — the turn's own
  output tokens over its own wall clock, not the provider's rate ([jobs](jobs.md#job-summary)).

## Capture — `bot::turn_usage::TurnUsage`
- One turn: `{ model, tokens: Tokens, reasoning, calls, reported_cost }`; `tokens.output`
  includes reasoning.
- `from_claude(&ClaudeResult)`: `result.usage` (`input_tokens` already uncached;
  `cache_creation.ephemeral_{5m,1h}_input_tokens`, else flat `cache_creation_input_tokens` = 5m;
  reasoning = `output_tokens_details.thinking_tokens`). `ClaudeResult.cost_usd` =
  `total_cost_usd` (per `claude -p` run, so no delta across `--resume`); `ClaudeResult.model` =
  `modelUsage` key with the highest `costUSD`.
- `from_agy(&agy::stream::Usage)`: input = `input_tokens - cache_read_tokens`, output =
  `output_tokens + thinking_tokens` (inferred Gemini counting; fixture has no cache/thinking).
- `from_harness(&harness::Usage)` (`usage_totals(stderr)`, `SAENGHARNESS_USAGE` lines): input =
  `input - cache_hit - cache_write` (prompt tokens include both), cache_read = `cache_hit`,
  cache_write_5m = `cache_write` (cc endpoint; it sets no ttl), calls = lines.
- The chatgpt route maps the backend's `cache_write_tokens` to
  `prompt_tokens_details.cache_creation_tokens`, so a ChatGPT turn's writes bill into the same
  `cache_write_5m` bucket; its write TTLs are 30 m / 12 h and that split is only logged
  ([chatgpt](chatgpt.md)). Measured 2026-11-20: 0 writes on real turns, reads only.
- Fixed 2026-10-30 (job 16b3d1e7, opus on cc, `เข้า 222 · ออก 208.4k · แคช 43.3M`; smoke S11.23):
  cache writes were dropped. Root cause confirmed: `cc_api::stream::Translator::usage` left
  `cache_creation_input_tokens` out of `prompt_tokens` and `CallUsage::read` never read
  `prompt_tokens_details.cache_creation_tokens`. Fix: prompt = input + cache read + cache write;
  `CallUsage::cache_write` -> `SAENGHARNESS_USAGE cache_write` / `usage.cacheWrite` -> ledger
  `cache_write_5m` + card `เขียนแคช`. The rest of that card was normal: 113 calls each re-reading a
  315k-482k context from cache sum to 44.7M cache read ($8.95 of the $13.17 turn).
- Live (owner, 2026-10-27): while the turn runs, the ⏳ card's Tokens field prices the harness
  `type=usage` stdout events (run-cumulative; `crates/harness/src/run.rs` emits them per call +
  every 5 s mid-stream) — `Backends::card_meter` prices the profile's model id (2026-10-30; was
  the `badge_pick` label, unpriced for exact-only rows) at `Ledger::prices()`, the same table and
  key as the ledger row, and adds the thread total ([progress](progress.md) Tokens field);
  unpriced model or no ledger = tokens without `$` ([progress](progress.md) Tokens field).
- `cost(prices, model)`: `reported_cost` (claude) wins, else `prices.price(model)`; `None` = no
  model or unpriced.

## Per-call and per-tool rows — `bot::call_usage`, bot.db tables `call_usage`, `tool_usage`
- Source: the harness turn's stderr (`stderr_all`), parsed by `call_usage::parse` (every key
  optional, unknown keys ignored):
  `SAENGHARNESS_USAGE {"input","output","tok_per_s","prompt_n","prompt_tok_per_s","cache_hit","cache_write","schema_tokens","estimate","prefix_break"}`
  (one per LLM call) and `SAENGHARNESS_EFFICIENCY {"tool","class","raw","sent","stages":[..],"stashed"}`
  (one per tool result; `class` optional). A line that is not a JSON object, or a tool line without
  `tool`, is skipped: WARN `op=efficiency.parse kind=.. err=..`; it never fails the turn.
  `SAENGHARNESS_EFFICIENCY` lines are filtered out of the visible stderr (`harness::stderr_diagnostics`).
- `call_usage(id, ts, channel_id, job_id, seq, input, output, cache_hit, cache_write,
  schema_tokens, estimate, prefix_break)`, index `call_usage_ts`; counters NULL when the key is
  absent. `input` is the raw harness value (prompt tokens incl. cache), unlike `turn_usage.input`.
  `tok_per_s`, `prompt_n`, `prompt_tok_per_s` are not stored.
- `tool_usage(id, ts, channel_id, job_id, seq, tool, class, raw, sent, stages, stashed)`, index
  `tool_usage_ts`; `stages` = JSON array text, `stashed` 0/1, `class` NULL until the harness sets it.
- `seq` = order of the line among the turn's parsed usage and efficiency lines (shared counter).
- Migrations: `call_usage::CALL_SCHEMA`, `TOOL_SCHEMA` appended to `bot::MIGRATIONS`. Same DB and
  retention as `turn_usage`.
- Write: `record_usage` calls `Ledger::record_lines(ts, channel, job, &usage.lines)` right after
  `Ledger::record`, same ts / channel / job as the `turn_usage` row; `harness_turn.rs` fills
  `TurnUsage.lines`. Failure = ERROR `op=efficiency.ledger table=.. job=.. err=..`, turn goes on.
  Read: `Ledger::call_rows(since)`, `tool_rows(since)`.
- Gate: `[efficiency] ledger` (`keys::EFFICIENCY_LEDGER`, default true). false = `lines` stay
  empty, no `call_usage` / `tool_usage` write; `turn_usage` unchanged. The harness prints both
  line kinds regardless.

## Ledger — `bot::turn_usage::Ledger`, bot.db table `turn_usage`
- Columns: `id, ts, channel_id, job_id, backend, model, effort, account, repo, input, output,
  cache_read, cache_write_5m, cache_write_1h, reasoning, calls, cost_usd REAL, ms, status`; index
  `turn_usage_ts`. Migration: `turn_usage::SCHEMA` appended to `bot::MIGRATIONS`.
- Wiring: `lifecycle/wiring.rs` builds `Ledger::new(open()?, pricing::read(config_file))`
  (bad overrides = WARN `turn-usage: price overrides ignored`, table only) and
  `Backends::with_ledger`. No ledger (tests) = nothing stashed or written.
- Flow: each backend turn calls `Backends::stash_usage(channel, job, TurnUsage)` (claude
  `claude_env.rs`, agy `agy_turn.rs`, harness `harness_turn.rs`); `run_on` clears the
  `(channel, job)` stash before the run and `record_usage` writes one row after it.
- Row fields: model = `TurnUsage.model` (claude `modelUsage`; harness = the turn's
  `profile_for` profile model) else the thread pick (`backend_profile` / `badge_pick`); effort
  from the same pick; repo = `claude_env::repo_project(pending repo)`; cost priced at write time
  (`TurnUsage::cost`); status `ok` / `error` (`is_error_result`). A backend that reported nothing
  still gets a row (zero tokens, calls 0). Refused backend keys (`agy`, unknown) write no row.
- Write/read failure = WARN `turn-usage: row not saved` / `turn-usage: read failed`; the turn
  is never failed by the ledger.
- Experience / continuity: `record_usage` keeps `Row::token_record()` per job
  (`claude::usage::turn_token_record`: `{badge: null, billed, input, cache_read, cache_write}`,
  billed = input + output + cache read + cache writes; a turn with `calls` 0 has no counters);
  `jobs.rs` takes it via `RunBackend::take_turn_tokens(job)` into `FinishedTurn.tokens`, which
  `Feed::after_turn` writes to `experience.tokens` and `registry_turns.tokens` (the daily
  report's cache line, `report::cache_line`). No ledger = `Null` = `{}` stays.
- Header cost (owner, 2026-10-26; card since 2026-11-03): after the row, a harness turn with a priced `cost_usd` sets
  the job's `TurnStats.cost = (cost, Ledger::thread_cost(channel))`, shown as `💵 $0.0004 · Σ $0.0123` (turn /
  thread total, `turn_usage::usd`: 4 decimals under $1, else 2) on the job summary card ([jobs](jobs.md#job-summary)).
  `thread_cost` = `SUM(cost_usd)` of the thread's `anvil` / `anvil:*` rows (old `harness` rows rewritten by the Anvil backfill), this turn
  included; unpriced rows add 0. Every harness profile counts, cc (Claude subscription via
  [cc-api](cc-api.md)) at the API-equivalent price (owner option B). Unpriced model = no `💵` line;
  llamacpp (price 0) = `💵 $0.0000 · Σ …`. Prices: `[pricing_*]` first (the profile provider's scoped one before an unscoped one), then the embedded table.

## Report — `bot::usage_report`
- One parser + one aggregation for `!tokens` and `saengharness diag tokens`:
  `parse(args, now, here) -> Result<Query, String>`, `report(&Ledger::rows(q.since), &q) -> Report
  { lines (sorted by key), total }`; each `Line` = summed `Tokens`, reasoning, calls, turns,
  `cost_usd` (priced turns), `unpriced` (turns with no cost), `counted` (turns with `calls` > 0);
  `mean_billed()` / `mean_cache_read()` = per counted turn (billed as `Row::token_record`).
- Flags (`USAGE`): `here` (= calling thread; `None` = error ``here` works only inside a Discord
  thread``), `--since all|today|<N>d|YYYY-MM-DD` (local midnight; `<N>d` = N days incl. today;
  default `7d`; `all` = no lower bound), `--split YYYY-MM-DD` (adds group `side` first: `<day` /
  `>=day`), `--until YYYY-MM-DD` (inclusive day), `--backend --effort --repo --account
  --status` (case-insensitive equal), `--model` (case-insensitive substring), `--thread <id>`,
  `--by` comma list of `day week month backend model effort thread repo account status side`
  (default `day`; week = ISO `YYYY-Www`; missing value = `-`). Errors name the bad flag.
- `render(&Report, &Query)`: header `tokens since <day> [until <day>] [<filter>=<v>...] [split=<day>]
  by <keys>`, one line per group `<key>  N turns  N calls  in X  out X  cache r X w X  hit P%  $0.0000[  avg
  billed X cache r X][  (N unpriced)]` (avg only when a turn has a token record; counts `1.2K` /
  `1.2M`), then `total ...`; no rows = `no turns`. The dashboard `Tokens` field shares this line.
- Cache-hit percent (`Line::cache_hit_pct`, the `hit` column, so `diag tokens` and `!tokens` agree;
  design U3): `cache_read / (input + cache_read + cache_write_5m + cache_write_1h) * 100`, rounded
  to an integer, `hit -` when the denominator is 0. `turn_usage.input` is already fresh input for
  every backend (`from_harness` subtracts cache hit and write from OpenAI-style `prompt_tokens`;
  claude `input_tokens` and agy are normalized in their `from_*`), so one formula fits all.
- `diag tokens --since all --split <day> --by backend` (default `--since 14d`). The ledger is the only source; turns before the ledger existed are not in it.
- Discord: `!tokens [flags]` / `!token` (`dispatch/commands.rs` `tokens`, `Commands.ledger` = the
  wiring's ledger): `here` = the calling channel; reply = `render` in code blocks, `here` adds
  `usage_report::thread_total_line(Ledger::thread_cost(cid))` = `harness thread total $1.75 (all
  time)` (the header's `$thread`, one resolver; owner 2026-10-26; the CLI has no `here`); parse error
  `❌ <error>`. `!usage` retired: replies `retired::USAGE`.
- Dashboard: `usage_report::dashboard_text(rows, now)` = the `total` lines of `--since today` and
  the default range, labelled `Today` / `7 days`; `UsageDashboard::embed` adds it as field
  `Tokens` ([usage dashboard](claude-accounts.md#usage-dashboard-usagedashboardrs)). Same
  `parse`/`report`/`line` as `!tokens`, so the field equals the reply's `total`.
- Gotcha: keys sort as strings (`thread` `10` before `2`).
- CLI: `saengharness [--config <file>] diag tokens [flags]` (`src/main.rs` `diag_tokens`): same
  `parse` with `here` refused, reads `<data_dir>/saengharness.db` read only, prints `render`. Errors
  `error: <parse error>` / `error: no db at <path>`, exit 1.

## Tests
- `crates/bot/tests/usage_report.rs` (parser, filters, groups, totals;
  `split_groups_before_and_after_with_per_turn_means`); `usage_dashboard.rs`
  `tokens_field_equals_the_tokens_command_totals`; smoke S8.6 `smoke_usage_dashboard` reads the
  posted card's `Tokens` field back from Discord; `commands.rs`
  `tokens_reports_the_ledger_with_here_and_flags`, `usage_shorthand_points_to_tokens`; smoke S5.22
  `smoke_backend_shorthand` posts `!usage` + `!tokens --by backend` to the test channel; `tests/diag_cli.rs`
  `tokens_reports_the_ledger_with_the_shared_flags` (built binary).
- `crates/common/tests/usage_cost.rs` (ccusage-derived tests + Saengharness lookups),
  `config_pricing.rs` (overrides); `crates/bot/tests/turn_usage.rs` (capture per backend);
  `crates/bot/tests/backends.rs` `ledger_*` (one row per turn, error/refused, token record);
  `jobs.rs` `a_finished_job_stores_the_turn_tokens_on_experience_and_registry_rows`.
- Smoke S4.4 `smoke_memory_feed` writes a real haiku turn's token record to both rows.
- Smoke `tests/smoke_turn_usage.rs` (S9.32; also reads the turn back via `usage_report` and `diag tokens`); S5.1 `smoke_harness_backend` asserts the harness
  turn's ledger row (model, tokens, cost > 0, repo) and reads the card's `💵` line back from Discord;
  `turn_usage.rs` `thread_cost_*`, `usd_*`; `backends.rs`
  `harness_summary_cost_carries_the_turn_and_the_thread_total` (2 turns, total stacks).
- Gotcha: `backends::harness_turn_runs_this_exe_in_the_thread_session` fails when the shell has
  env `DEEPSEEK_API_KEY` set (the real key leaks into the test's settings; pre-existing, not
  ledger). Run with `env -u DEEPSEEK_API_KEY`.
