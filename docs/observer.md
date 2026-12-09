# Observer (memory)

> **Outdated (owner, 2026-12-09):** no observer LLM any more; memory goes to upstream claude-mem
> over MCP, token-free ([claude-mem-mcp](designs/claude-mem-mcp.md)). Removed by that design.

Turns one tool event (or one turn end) into parsed observations (or a summary) via an LLM chain.
Memory worker's observer: prompts, XML parse, reply classifier. No queue, no store:
callers own both (queue = M4.9).

## Where
- `crates/memory/src/observer.rs` (re-exports), submodules in `crates/memory/src/observer/`:
  - `mode.rs`: `Mode::builtin()`, embedded `assets/memory/observer_mode.json` (types + prompt strings, 32 required keys).
  - `prompts.rs`: `build_init_prompt`, `build_continuation_prompt`, `split_framing_prompt`, `build_observation_prompt`, `build_summary_prompt`, `strip_image_payloads_from_field`, `wrap_prior_context`, `OBS_PROMPT_FIELD_MAX_CHARS` (16_000 UTF-16 units; head 60% + tail 30%, never splits a surrogate pair).
  - `parse.rs`: `parse_agent_xml(raw, types) -> ParseResult::{Valid(Parsed), Invalid}`. Skip sentinel `<skip_summary reason=.../>` wins anywhere; first root decides observations vs summary; unknown type falls back to the first mode type; unknown tags reported in `schema_drift`.
  - `classify.rs`: `classify` (Xml/Idle/Prose), `failure_kind` (Auth > Quota > ContextOverflow > Transport) on prose replies.
  - `chain.rs`: `Observer`, `Link`, `LinkId`, `Clock`, `ObserverConfig`, `chain_specs`.
  - `claude.rs`: `ClaudeLink`, `claude_args`, `child_env`, `parse_result`, `write_observer_settings`.
  - `http.rs`: `HttpLink` (`common::llm`, non-stream), `build_links`.
- Tests: `crates/memory/tests/observer_{parse,classify,prompts,chain,claude}.rs`.

## API
- `build_links(&Settings, &ProgramInputs, work_dir, AccountEnv) -> io::Result<Vec<Box<dyn Link>>>`: writes `<work_dir>/observer_settings.json`, claude first, then each HTTP tier with a key.
- `chain_specs(&Settings)` (M10.4d follow-up): tiers from `[provider_*]` of `settings.config_file()` (reread per call; where `!key` saves keys) first. DeepSeek = first provider with a key on host `api.deepseek.com` (`Catalog::keyed`, `profiles::DEEPSEEK_HOST`); no flat fallback (top-level `DEEPSEEK_API_KEY` retired 2026-10-26, boot moves it). z.ai = first provider with a key on host `z.ai` / `*.z.ai` or named `zai` (where boot moves the retired `[harness]` z.ai keys, any host); no flat fallback. Model stays `LinkId::name()`. Missing file = flat keys silently; unreadable = WARN `observer: provider sections unreadable, no HTTP tier`. Live smoke S4.5.
- `Observer::new(links, Arc<dyn Clock>, ObserverConfig)`; real clock `SystemClock`.
- `observe(&ObserveRequest).await` / `summarize(&SummaryRequest).await -> Result<Outcome, ObserverError>`.
  - `Outcome::Parsed { parsed, link }`, `Outcome::Dropped { link, reason }`, `Outcome::SkippedTool`.
  - `ObserverError::AllLinksFailed { failures: Vec<(LinkId, LinkFailure)> }`.
- `held_until(LinkId) -> Option<Instant>`.

## Prompt split
- System = init framing (`prompt_number <= 1`) or continuation framing, minus the `<observed_from_primary_session><user_request>` block (date = UTC today).
- User = that request block + `\n\n` + observation prompt (or summary prompt).
- One event per call, no conversation history (each call is one-shot).

## Chain
- Order: claude haiku (`Program::Claude`, S5.1 argv, prompt on stdin) -> DeepSeek `deepseek-flash` (`https://api.deepseek.com`) -> z.ai `glm-5.3-flash` (provider `base_url`, trailing `/` trimmed).
- HTTP tier without its key (DeepSeek provider `api_key`; z.ai provider `api_key`) is left out.
- Each call: `tokio::time::timeout(llm_timeout)` (elapsed = Transport). A prose reply that `failure_kind` matches counts as that failure.
- Transport: retry same link `retries` (2) times, `retry_delay` (2 s) apart.
- Link failure: hold 15 min (Auth), none (ContextOverflow), else 5 min; then next link. Held link skipped until `now >= until`.
- Malformed reply (empty, prose, unparseable, wrong root): ask same link once more (observe adds `OBSERVATION_SCHEMA_REMINDER`, summarize resends the same prompt); still malformed: `Dropped`, no hold, chain stops.
- observe accepts observations or skip sentinel; summarize accepts `<summary>` (skip included).
- Skip list (`skip_tools`, case-insensitive): `SkippedTool`, no call.

## Claude link
- Argv: `-p --output-format stream-json --verbose --model haiku --effort low --thinking disabled --tools "" --strict-mcp-config --setting-sources "" --settings <path> --disable-slash-commands --no-session-persistence --permission-mode dontAsk --system-prompt <system>`. Never `--bare`.
- Settings file content = `OBSERVER_SETTINGS_JSON` (three builtin plugins off).
- Env: `child_env(parent, account)` = parent env minus `DISCORD_BOT_TOKEN`, `AZDO_PAT`, `CLAUDECODE`, `CLAUDE_PID`, `CLAUDE_CODE_*`, `CLAUDE_CONFIG_DIR` (case-insensitive), plus `account`; `SHOW_TOOL_CONSOLES=0`.
- Account (2026-10-27): `ClaudeLink::new(.., account: AccountEnv)`, `AccountEnv` = `Arc<dyn Fn() -> Vec<(String, String)>>` read per call; wiring hands `accounts.env_for(&accounts.effective_dir())` (the account new threads get; `~/.claude` = no env). Smoke `smoke_memory_feed::the_observer_claude_link_runs_on_the_account_it_is_handed` (S4.6).
- Runs on `spawn_blocking` (JobObject is not `Send`): child in a kill-on-close job, own deadline = `llm_timeout`, tree kill on expiry.
- Reply = last `{"type":"result"}` line; `is_error` classified by `failure_kind` (else Other); no result line: stderr classified.

## HTTP link
- `ClientConfig::openai_compatible`, `CallOptions { max_tokens: Some(max_output_tokens), max_retries: 0 }` (retries live in the chain), `strip_think_scaffolding` on the text. No temperature.
- Error: status 401/403 Auth, 429 Quota, `is_transient_network` Transport, else `failure_kind(text)` or Other.

## Settings
| Key | Default | Rule |
|---|---|---|
| `MEMORY_SKIP_TOOLS` | `ListMcpResourcesTool,SlashCommand,Skill,TodoWrite,AskUserQuestion` | comma list, trimmed, empties dropped |
| `MEMORY_LLM_TIMEOUT_MS` | 180000 | clamp 1000..=3600000 |
| `MEMORY_OBSERVER_MAX_OUTPUT_TOKENS` | 4096 | digits only, 256..=1000000, else default |
| `[provider_*] api_key` on `api.deepseek.com` | none | DeepSeek tier on/off |

## Deviations from the memory worker
- Pretty JSON keys sorted (serde_json without `preserve_order`), so `<parameters>` key order may differ.
- One-shot calls: no per-session conversation history; malformed = re-ask once then drop.
- Not implemented: `MEMORY_MODEL` choice, Codex prompt variant, per-turn batching.
- Regex classes: Rust `\b`/`\s` are Unicode-aware where JS is ASCII; drift-tag class kept ASCII.

## Log lines
- DEBUG `observer: tool skipped` tool, reason=`skip list`.
- WARN `observer: link skipped` link, reason=`held`, held_s.
- WARN `observer: link retry` link, attempt, error.
- WARN `observer: link failed, falling back` link, reason (FailureKind), hold_s, error.
- WARN `observer: malformed reply, asking again` link, reason, len, preview.
- WARN `observer: reply dropped` step, link, reason, len, preview.
- WARN `observer: all links failed` step, count, outcome=`error`.
- INFO `observer: reply parsed` step, link, count, skipped, ms, outcome=`ok`.
- INFO `observer: chain built` count, links. WARN `observer: link left out` link, error, reason.
- WARN `observer: claude pipe read failed` / `claude stdin write failed` / `claude wait failed` / `claude kill failed` / `claude reap failed` error.
- `observer: claude writer join failed` / `claude stdout join failed` / `claude stderr join failed` WARN — `reason` (thread panicked).
- `observer: bad event timestamp` WARN — `epoch`, `reason` (epoch 0 used).
