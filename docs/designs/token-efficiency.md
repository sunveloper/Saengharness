# Token Efficiency Subsystem (native)

Status: approved 2026-11-29 (owner); P0 built (TE.W1-W6, root `TODO.md`), P1/P2 not started.
Base `0e08c68` (draft), `96b7b75` (implementation). As built: see `### P0 as built`.
Scope: scout 13 token-optimization repos plus the 2 baselines, then design a native subsystem
inside Saengharness. No crate from those repos is added as a dependency, and no sidecar,
proxy or external CLI runs at runtime.

Clones (depth 1, read-only reference, outside this repo):
- `C:/1/token-scout/<name>`:
  - Chisle `2f927e7`
  - tokenade `dfd8fa4`
  - token-efficiency `8dc98e1`
  - kompact `2018543`
  - pxpipe `05809cb`
  - serena `46f5dca`
  - code-review-graph `bbdda4b`
  - lean-ctx `96a37a1`
  - mcp-compressor `225a612`
  - compressmcp `b3e18dc`
  - codeburn `3d6fea4`
  - caveman `e74a11c`
  - ponytail `ebd8654`
- Baselines: `C:/1/rtk` `dcd04c39`, `C:/1/headroom` `6a50f22c`.

Conventions in this doc:
- "seen" = read in source. "inferred" = not read. Savings numbers are the upstream repos' own
  claims unless stated otherwise. None were reproduced here.
- `run.rs` = `crates/harness/src/run.rs`, `compact.rs` = `crates/harness/src/compact.rs`.

## Goals
- Fewer billed tokens per solved task on Anvil (the harness) first, then the Claude CLI backend.
- Prompt-cache hit rate unchanged or better: no optimization may rewrite cached bytes on every turn.
- Every stage can be toggled in config, fails open (on error the original text goes through),
  and is measured (tokens before and after, per tool, per call).
- Native Rust in this workspace, reusing the deps already in `Cargo.lock`.

## Non-Goals
- Image rendering of text (pxpipe), ML or ONNX compressors (headroom Kompress), an LSP client
  (serena), embeddings.
- Rewriting history on every turn (kompact `observation_masker`, `cache_aligner`, per-turn
  tool selection).
- Proxies and sidecars (rtk-proxy, headroom-proxy, kompact, tokenade `llm_proxy`, lean-ctx proxy).
- Porting provider log parsers or pricing tables (codeburn). Saengharness records usage at the source.

---

## 1. Current pipeline summary (Saengharness, traced on `0e08c68`)

### Workspace and reusable deps
- Crates: root `saengharness`, `crates/{bot,common,harness,memory}`, `xtask`. Edition 2024.
- Already locked and reusable (seen in `Cargo.lock`):
  - `tree-sitter` 0.27.1 plus 10 grammars, used in `crates/common` only (codegraph).
  - `tiktoken-rs` 0.12.1 (harness).
  - `regex` 1.13.1, `fancy-regex`.
  - `sha2` 0.10.9 (`crates/harness/Cargo.toml:27`).
  - `serde_json` with `preserve_order` (harness).
  - The ripgrep libs (`grep-*`, `ignore`).
  - `rusqlite` 0.40.2 / `libsqlite3-sys` 0.38.2 (bot, common, memory).
- Hard constraint: `libsqlite3-sys` declares `links = "sqlite3"`, so only one version may exist
  in the build graph. This blocks rtk (rusqlite 0.43), headroom-core (0.43 bundled), lean-ctx
  (0.41) and tokenade (0.32) as dependencies.

### Execution loop (harness, Anvil)

| Stage | Where | Lifetime and cache behavior |
|---|---|---|
| System prompt | `prompt::build_with` `prompt.rs:225-296`, stored in `RunState.system` (`session.rs:26-33`) | Static per thread. `with_date` (`prompt.rs:300`, applied ~`run.rs:894`) rewrites the date line, so the system prefix changes once per day |
| Owner rules pack | `clear::folded_rules_text` (`crates/bot/src/clear.rs:229`, called at `jobs.rs:1877`), in the thread's first user message | Once per thread, then part of the cached history. `assets/prompts/backend_rules.md` is 28,309 bytes; `sub_agent_rules.md` is 8,560 bytes |
| Per-turn blocks | bot: `jobs.rs:1757-1800` (memory suffix, goal, gates, preferences); harness: `run.rs:917-947` (`prompt_hook`, notebook digest) | Appended to the new user message, so append-only and cache-safe |
| Tool list | `tools/mod.rs:187-282 all_with_requestable`; defs built once `run.rs:~972`, sent at `run.rs:1044` | Static per run. Grows only at a `request_tool` unlock (`run.rs:1454`), which breaks the cache once |
| Pre-flight | `drop_unanswered_tool_calls` `run.rs:1004`; `trim_images` `run.rs:1006` (`compact.rs:142`); `context_tokens` (`compact.rs:107`, o200k x1.35, re-tokenizes everything each step) | Trim rewrites old images once its threshold is passed |
| Compaction | `maybe_compact` `run.rs:1019`, `:1075` (overflow); `compact_messages` `compact.rs:710`; `summarize_tool_result` `compact.rs:393` | No model call. Triggers: ContextLimit, CacheExpiry (idle longer than the TTL and above a floor, `compact.rs:802-842`), Manual. This is the cache-aware rewrite point |
| Request | `ChatRequest` `run.rs:1042`; `wire::build_body` `crates/common/src/llm/wire.rs:157-197` | Generic OpenAI-compatible providers: no `cache_control`, implicit prefix caching (DeepSeek, GLM, Grok, llama.cpp `cache_n`) |
| Tool dispatch | `LlmRunner::dispatch` `run.rs:715-835`; `Dispatch::Done` built `run.rs:809,831` | |
| Tool result | `Dispatch::Done` arm `run.rs:1369`, pushed as `Message::Tool` at `run.rs:1421`, `history.extend(results)` `~run.rs:1464` | The single point that has tool name, input and output before insertion. Precedent: `write_todos_unchanged` rewrites output there (`run.rs:1370-1380`) |
| Usage | `CallUsage::read` `crates/common/src/llm/response.rs:143-157` (input, `cache_hit`, `cache_write`); stderr `SAENGHARNESS_USAGE` per call (`run.rs:~397`); bot `USAGE_MARK` `crates/bot/src/harness.rs:390`; table `turn_usage` (`crates/bot/src/turn_usage.rs:15`) | Stored per turn. Per-call figures are summed away |

### Built-in tools: caps and gaps
- `run_terminal_command` (`tools/terminal.rs`):
  - `DEFAULT_COMMAND_OUTPUT_LIMIT = 50_000` chars (`:29`).
  - `BoundedOutputBuffer` keeps head and tail and writes a spill file (`terminal_output_spill_path` `:376`, temp dir, pruned after 1 day).
  - Redacts via `common::redact::scrub`.
  - `strip_colors` (`:137`) removes only `ESC[<digits;>m`. Cursor and erase CSI, OSC, `\r` progress redraws, repeated lines and command-specific noise all reach the model.
- `read_files` (`tools/files.rs:18-21`):
  - Caps: 2000 lines, 50k chars per file, 100k chars per call, 20k tokens per call.
  - Dedupes identical ranges within one call only. No cross-call re-read cache.
  - `READ_GATE` (`files.rs:36-70`) adds folded outlines for whole-file reads of big source files (`crates/bot/src/read_gate.rs:292`).
- `code_search` (`tools/search.rs`): ripgrep libs, `max_output_len` 20k (`:54`), `truncate_output` (`:673`) is a plain char clip.
- `read_url` 20k chars (`tools/web.rs:20`).
- Host tools (`src/harness_builtins.rs:33-80`):
  - craft and roblox use a 3-tool find/schema/call gateway (`crates/bot/src/craft.rs:45,604-660`).
  - Memory MCP `outline`/`unfold` (`crates/bot/src/mcp_memory.rs`), rendered by `crates/common/src/codegraph/folded.rs` (`render_outline :79`, `render_unfold :140`).
  - `callers_of` (`crates/common/src/codegraph.rs:475`) exists but no tool exposes it to the model.

### Backends and which hook points apply

| Hook | Harness | Claude CLI | api-proxy |
|---|---|---|---|
| Post-tool result (`run.rs:1369`) | yes | only through a PostToolUse hook, which is not wired today (`crates/bot/src/hooks.rs:64,73` has PreToolUse and SessionStart only) | n/a |
| Read cache (`files.rs`) | yes | PreToolUse read-gate hook is a stub (`docs/ctx.md`) | no |
| Compaction (`compact.rs`) | yes | the CLI's own autocompact and rollover (`claude/rollover.rs`) | no |
| Tool schema | yes | owned by the CLI | `tools_value` (`cc_api/request.rs:122-143`) |
| Rules and skills text | yes | yes (rules file, `--add-dir`) | no |
| Usage | per call (stderr) | per turn (`ClaudeResult.usage`) | synthesized |
| Cache control | implicit | the CLI's own | `cc_api` sets 3 `cache_control` breakpoints (`cc_api/request.rs:~270-302`); `chatgpt_api` sets `prompt_cache_key` (`chatgpt_api/request.rs:162,210`) |

### Telemetry today vs missing
- Present:
  - `turn_usage` per turn (input, output, cache_read, cache_write_5m and _1h, reasoning, calls, cost_usd, ms).
  - `feature_usage` counts `tool:<name>` per day, with no size.
  - Job traces (`crates/memory/src/experience/trace.rs:135-146`).
  - `!tokens`, `saengharness diag tokens`, the per-thread budget cap.
- Missing:
  - Per-call rows.
  - Cache-hit percent.
  - Tool-result size (raw and sent) per tool.
  - Tool schema tokens per request.
  - Estimate (`context_tokens`) vs actual `prompt_tokens`.
  - Why a cache miss happened (compaction, image trim, date flip, tool unlock, 400 retry).
  - Repeated-read, retry or loop detection.

### Unknowns to settle in P0 (cheap measurements)
- U1 Total tool-schema tokens per request: not measured anywhere.
- U2 Whether `compact_messages` keeps the folded owner-rules text from the first user message.
- U3 `input` semantics per provider for a cache-hit percent: OpenAI-style `prompt_tokens`
  includes cached tokens, Anthropic `input_tokens` excludes them. The formula must normalize.
- U4 Whether the Claude CLI honors PostToolUse output replacement for built-in tools.
  compressmcp uses `updatedMCPToolOutput` for MCP tools only; rtk claims `updatedToolOutput`.
- U5 Whether the harness re-injects a role's skill text on every turn (`docs/skills.md:18`
  says caveman ultra is "active for every role").

---

## 2. Source-code scout matrix

Verdicts: **adopt** = port as is, natively. **adapt** = port the idea, changed to fit.
**drop** = do not use.

| Repo | License | Lang | Layer(s) | Key mechanism (file) | Fidelity | Cache | Verdict |
|---|---|---|---|---|---|---|---|
| rtk (CLI, text) | Apache-2.0 | Rust | L4 | per-command filters (`src/cmds/rust/cargo_cmd.rs:1098,1264`, `git_cmd.rs:1335,3208,3266`, `pytest_cmd.rs:119`), 8-stage TOML filter (`src/core/toml_filter.rs:624`), `rtk-text::strip_ansi` | lossy (filters) | append-only | adapt: port filters and TOML DSL ideas. CLI crate unusable (private mods `src/lib.rs`, rusqlite 0.43) |
| rtk (engine, proxy) | BUSL-1.1 until 2030-09-09 (`engine/LICENSE:23`) | Rust | L4 | chains `ansi,progress,dedup,base64_elide,cap` + `never_worse` (`engine/src/chain.rs:21-58`) | mixed | append-only | drop the code (license). The ideas are public in Apache sources elsewhere |
| headroom | Apache-2.0 | Rust+Py | L4 | `headroom-core` per-type compressors (SmartCrusher JSON, Log, Search, Diff, Code), `content_detector`, live-zone token gate (`crates/headroom-core/src/transforms/live_zone.rs:170-217,1650-1760,2227`) | lossy, gated | live zone only | adapt: port detector + Log/Search/Diff ideas. Not a dep (rusqlite 0.43 bundled, `serde_json` `arbitrary_precision` leak) |
| lean-ctx | Apache-2.0 | Rust | L3 L4 L5 L6 | `lean-ctx-patterns` (~90 per-command handlers, `shorter_only`, `has_vcs_owner`); `safety_needles`; `lossless_collapse`; `json_crush` `_defaults` + `reconstruct`; unchanged-read stub with mtime+md5 verify (`cache/session.rs:213-260`, `validation.rs`); staircase `history_prune` (STRIDE 16, KEEP_MIN 8) | lossless (collapse, stub) to lossy | stub append-only; pruner jumps per stride | adopt needles, collapse, VCS rule; adapt stub, json crush, pruner. `BENCHMARKS.md` withdrew all figures |
| tokenade | MIT OR Apache-2.0 | Rust | L4 L5 L6 | `fold_gate::pays` (`(folded+legend)*10 <= original*9`); `keeps_every_word_of` (`filter/safety.rs:209`); error-rescue middle cut + `coverage_knee` (`tk-fold/src/compress.rs`); stash+summary 5000-token threshold (`tokenade-core/src/disclose.rs`); `superseded_tool_use_ids` (`tk-fold/src/superseded.rs`); `cache_gate::worth_rewriting` | lossless (stash), lossy (fold) | stash append-only; masking only when cold | adopt pays, stash, cache gate; adapt superseded masking at compaction, read dedup. Drop command rewrite, JSON compaction, read-mode ladder |
| Chisle | MIT | JS | L1 L4 | `hooks/chisle-compress-output.js`: scrub at 1024 chars (ANSI, text-level JSON minify, blank-run, repeat ≥4, passing-test runs ≥6); elide at 8000 chars (head 60, tail 40, 12 error lines, spill); same-tool dedup ≥2048; `NEVER_COMPRESS` read/edit/write; `MIN_WIN` 64 | near-lossless scrub, lossy elide | at result time | adopt scrub + tool policy; adapt filters (`chisle-command-filters.js`) |
| kompact | MIT | Py | L4 L5 | `log_compressor.compress_log` (normalized repeat runs ≥3); `json_crusher.crush_array` (`[CONSTANTS]` + rows); `observation_masker` and `cache_aligner` rewrite history per request | lossy | history-wide, so breaks the cache | adapt log normalize; drop the rest |
| pxpipe | MIT | TS | L5 | text rendered to PNG via glyph atlas (`src/core/render.ts`), per-provider vision cost (`vision-cost.ts`), boundary quantized `collapseChunk` 50 (`history.ts`) | exact identifiers corrupt (dense hex 0/15 on Claude 5.5, `docs/NOT-OCR.md`) | quantized | drop. Text-only providers (DeepSeek, llama.cpp); edits need exact bytes |
| compressmcp | MIT (`package.json`) | TS | L4 | key aliasing via `tersejson` + legend line (`src/compress/terse.ts`, `dictionary.ts`), gate ≥500 tokens, `mcp__*` only | lossless (round-trip tests) | at result time | adapt as native columnar JSON (no dep) |
| mcp-compressor | Apache-2.0 | Rust | L2 L4 | description levels Low/Medium/High/Max (`compression/engine.rs:165,186`); 2-stage `get_tool_schema`/`invoke_tool` (`server/compressed.rs:997-1040`); missing-fields error carrying the schema (`:976`); shrinkfit output cap + recovery file | lossless after fetch | constant 2-3 schemas | adapt the gateway pattern we already have in `craft.rs`. Not a dep (rmcp, axum, shrinkfit) |
| serena | GPL-3.0+ app, MIT SolidLSP | Py | L3 | LSP symbol tools; name-path `Class/method` + `[i]`; `TextOutputUtils.limit_length` shorten-ladder (`util/text_utils.py:989`, `repl/api/lsp_api.py`) | lossless bodies | n/a | adapt name-path and shorten-ladder (ideas only, GPL). Drop the LSP |
| code-review-graph | MIT | Py | L3 | SQLite graph (`graph.py:350-417`), `get_impact_radius` bounded BFS depth 2, max 500 nodes (`graph.py:4616,4663`), `get_minimal_context` ~100 tokens | syntactic, name-matched edges | n/a | adapt impact BFS over our `calls` table. Drop parser, communities, embeddings |
| codeburn | MIT | TS | L6 | waste detectors (`src/optimize.ts`): duplicate reads `:1575`, junk reads `:1522`, low cache hit <80% `:4131`, cache bloat x1.4 `:3435`, context-heavy 25:1 `:3945`; live loop guard 4/8 identical, retry 3/5 (`src/guard/store.ts:62-65`) | heuristic | n/a | adopt low-cache-hit + loop guard; adapt read and retry detectors. Drop parsers, LiteLLM, UIs. It has no oversized-result detector |
| caveman | Apache-2.0 (≥3.0) | md+Go | L1 (L4 engine) | 9-rule style skill; per-turn reminder optional (`src/hooks/caveman-mode-tracker.js:335-411`); `docs/HONEST-NUMBERS.md`: `caveman` 3% shorter than an "Answer concisely." control, `ultracave` 35% | terseness can hurt clarity | SessionStart static | adapt wording. Drop Go engine (concept already covered by L4) and the per-turn reminder |
| ponytail | MIT | md+js | L1 | v5 skill 3,548 B: smallest-complete-change ladder, "list every place first", test for risky logic, `shortcut:` comment; level filter (`hooks/ponytail-instructions.js:12-35`) | can under-deliver scope (counter-rules present) | static | adopt v5 text (ours is 6,707 B, older v4) |
| token-efficiency | MIT | md | L1 | `CORE.md` 639 B at session start; "a capped search does not prove absence", keep exit status when piping, no polling | n/a | static | adapt: 3 lines into our token-discipline section |

### Deep-dive notes (decisive details only)

- **Never-inflate guards.** There are four strengths of the same idea; combine them.
  - rtk `never_worse`.
  - lean-ctx `shorter_only` (token count, whitespace-normalized ties).
  - tokenade `pays()` (≥10% saving after counting the marker).
  - Chisle `MIN_WIN` 64 chars.
- **VCS passthrough** (lean-ctx `has_vcs_owner`): git/gh/hg output never falls through to log or
  test heuristics, because a commit subject such as `fix: pending_errors` would be read as an error.
- **Search-shaped output** (lean-ctx, GH#1663): if ≥90% of at least 20 lines look like
  `path:line:`, keep a contiguous prefix. Never sample the middle. The error-line rescue must not
  run on search results (tokenade `line_cap_results`).
- **Safety needles** (lean-ctx `safety_needles`, tokenade `is_error_line` with `inside_a_name`
  so that `thiserror` does not match): lines kept from the elided middle. Caps: lean-ctx 200,
  Chisle 12 x 300 chars, tokenade `MAX_RESCUED` 10.
- **Elision marker must carry a recovery handle.** Tokenade measured that folding below its own
  threshold can drop the summary and increase net bytes (`elision.rs:1-40`). The marker always
  names the stash path.
- **Unchanged-read stub fails closed** (lean-ctx):
  - A stat or read error counts as stale.
  - Windows lock retry 3 x 15 ms.
  - A read cut by budget is never stubbed.
  - Reset after compaction.
- **Superseded masking** (tokenade): a read followed by an edit of the same file, or a verbatim
  re-run of a command. Errors are never masked. A read followed by a re-read is not masked,
  because the first read is the diff base. `Gate::NetGain(40)`.
- **Cache gate** (tokenade `cache_gate.rs`): `gain = saved x cache_read x remaining_turns`
  (assumed 3) and `cost = tokens_after_rewrite_point x cache_write`. Always allow a rewrite when
  nothing after the rewrite point is cached.
- **Cache thrash** (tokenade `tk-agents/src/cache_thrash.rs`): about 24% of spend over 38.7k
  calls came from request-shape changes (thinking/effort parameters, tool or skill list
  mutation) while the cache was warm.
- **Two-stage tools.** mcp-compressor's lazy listing makes `tool_input` a free `object`, so
  provider-side schema-constrained decoding is lost and weaker models degrade. Use it only for
  large, rarely-used bundles. Saengharness's craft gateway already does this.

### Measured or claimed numbers (for expectation setting only)

| Claim | Source |
|---|---|
| Terminal output read is 28% of raw over 37 commands; 4 agent tasks cost 73% of baseline | Chisle `README.md` |
| 41% total (21-57% per scenario) on MCP-style payloads (Python path) | headroom `benchmarks/results/index_proof_table.txt` |
| -40% average on JSON record sets (self-reported) | compressmcp `README.md` |
| per-filter test floors ≥20%; cargo build JSON ≥60% | rtk `src/cmds/rust/cargo_cmd.rs:2688,3411` |
| git log filter 98.2%, file skeleton 61.6%; several rows 0% | tokenade `benchmarks/results-baseline.json` |
| read-view ladder -8% over 50,043 files | tokenade `tk-fold/src/read_view.rs` |
| all historical figures withdrawn | lean-ctx `BENCHMARKS.md` |
| ponytail v5: output tokens -45%, cost -26%, hidden checks 97% vs 96% (39 tasks x 5 runs, Opus 5.5, no shell) | ponytail `benchmarks/results/2026-10-07-agentic.md` |
| caveman 3% vs concise control; JetBrains 86 tasks -8.5% output, p=0.82 | caveman `docs/HONEST-NUMBERS.md` |

---

## 3. Cross-repo synthesis

| Cluster | Repos | Strongest pattern, chosen hybrid |
|---|---|---|
| Shell/tool output normalize | rtk, lean-ctx, Chisle, tokenade, headroom | Chisle scrub tier (cheap, near-lossless) + full CSI/OSC strip + `\r` last-frame collapse (rtk `progress`) |
| Repeat collapse | lean-ctx, Chisle, kompact, rtk `dedup` | lean-ctx `lossless_collapse`: ≥3 byte-identical lines become `[xN identical lines]`; refuse if the input already holds the marker; invertible |
| Command filters | rtk, lean-ctx, Chisle | rtk filter shapes (Apache) + lean-ctx `has_vcs_owner` + Chisle passing-test run collapse; small set first |
| Oversize handling | tokenade, Chisle, lean-ctx, mcp-compressor | tokenade stash (lossless, content-hash) + lean-ctx needles + search-shaped prefix rule + Chisle head/tail sizes |
| JSON | headroom SmartCrusher, lean-ctx json_crush, compressmcp, kompact | lossless only: text-level minify (Chisle; avoids big-int rounding) + columnar for homogeneous arrays with an exact inverse in tests |
| Guards | rtk, lean-ctx, tokenade, Chisle | `never_worse` + `pays()` ≥10% and ≥64 chars + error-line survival check |
| Re-read cache | lean-ctx, tokenade | in-process ledger; sha2 verify on every hit; stub only if the delivering message is still in history |
| Structural reading | serena, code-review-graph, tokenade skeleton, lean-ctx signatures | reuse our codegraph: expose `callers_of`, add impact BFS, name-path unfold, shorten-ladder; skeleton read only on request |
| Tool schemas | mcp-compressor, kompact TOON, lean-ctx terse | measure first; hand-shorten our descriptions; gateway only for big optional bundles; never per-turn selection |
| Compaction | tokenade superseded, lean-ctx stride, pxpipe chunk, headroom live zone | mask at the existing compaction boundary (free); optional stride pruner behind the cache gate |
| Behavior | caveman, ponytail, token-efficiency, Chisle | static per thread (already); refresh texts; level filtering to shrink injected bytes |
| Telemetry | codeburn, tokenade gain, lean-ctx savings_tracker | record at source: per-call and per-tool rows, break reasons, detectors over our own tables |

### Prompt-cache preservation rules (binding for every stage)
- **C1 Transform once, before the first send.** A tool result is rewritten only between
  `Dispatch::Done` (`run.rs:1369`) and `results.push` (`run.rs:1421`). After insertion its
  bytes never change, except at a C4 point.
- **C2 Deterministic.** The same input gives the same bytes: no clock, no random, no counter
  in the text. The stash name is a content hash.
- **C3 Stable prefix.**
  - System prompt and tool list do not change within a run. Description edits are build-time.
  - The date line does not flip mid-thread (P1.6).
  - Request-shape options (effort, `extra_body`) do not change mid-run.
- **C4 History rewrites only at existing break points:** compaction (any trigger) and a cold
  cache (`CacheExpiry`). The optional stride pruner (P2.6) adds one rewrite per stride, only
  when `worth_rewriting` says so.
- **C5 Per-turn additions are append-only,** in the tail user message.
- **C6 Every break is recorded** with its reason (P0.1), so a cache miss can be explained.

Static/append-only optimizations: L1 text, L2 schema edits, L3 stubs, L4 result transforms.
Boundary transforms: L5 masking and pruning.

---

## 4. Proposed native architecture

### Lifecycle flow (harness)
```
bot run_job ─ memory suffix, goal, gates (append, per turn)
harness LlmRunner::run
  system  = prompt::build_with (static per thread)       L1 texts, P1.6 date freeze
  tools   = defs (static per run)                        L2 audit, gateways
  step loop
    drop_unanswered / trim_images / context_tokens
    maybe_compact ─► efficiency::mask_superseded          L5 (boundary only, C4)
    ChatRequest ─► wire::build_body ─► provider
    Finish ─► ledger.call(usage, schema_tokens, estimate, prefix_break)     L6
    tool calls ─► dispatch ─► call_tool
       read_files ─► ReadLedger::check (stub or full)     L3
       Dispatch::Done(call, input, output)
         ─► efficiency::compact_tool_output ─► stash      L4 (C1, C2)
         ─► ledger.tool(raw, sent, stages)                L6
         ─► LoopGuard::observe ─► append note             L6 live
       results.push(Message::Tool)   (append-only)
```
Claude CLI (P2): the same `common::efficiency` functions run from a native
`saengharness hook post-tool` once U4 is confirmed. The api-proxies do not transform anything:
the harness already sends compacted results, and a proxy rewrite would diverge from the
history the harness keeps.

### Module layout
Pure functions go in `common`, so the harness (P0) and the bot's Claude hook (P2) share them.
`common` already hosts `redact::scrub`, which the terminal tool uses. Wiring and state go in
`harness`.

```
crates/common/src/efficiency/
  mod.rs        ToolClass, Policy, compact(), guards (never_worse, pays, needles_survive)
  normalize.rs  CSI/OSC strip, CR last-frame, trailing ws, blank-run collapse
  collapse.rs   lossless repeat collapse + expand (test inverse)
  elide.rs      head/tail + safety needles, search-shaped prefix, marker
  json.rs       text-level minify, columnar encode + decode (tests only)
  filters/      git.rs cargo.rs pytest.rs npm.rs docker.rs  (P1)
crates/harness/src/efficiency.rs
  wiring at run.rs Dispatch::Done, stash under the session dir, ReadLedger, LoopGuard,
  ledger stderr line, env → Config
crates/bot/src/waste.rs           (P1) detectors over call_usage / tool_usage / traces
```

### Interfaces (sketch; final names settle at implementation)
```rust
// crates/common/src/efficiency/mod.rs
pub enum ToolClass { Exec, Search, Web, Mcp, Exact, Other }
// Exec: run_terminal_command, task_output.
// Search: code_search, glob.
// Web: read_url, web_search.
// Mcp: craft_call, roblox, computer, rust_anything host tools.
// Exact: read_files, write_file, str_replace, agent, send_message, ask_user. Never touched.
// Other: normalize only.

pub struct Input<'a> { pub tool: &'a str, pub class: ToolClass, pub command: Option<&'a str>, pub text: &'a str }
pub struct Config { pub normalize: bool, pub filters: bool, pub json: bool, pub collapse: bool,
                    pub elide_tokens: usize, pub head_lines: usize, pub tail_lines: usize, pub needle_lines: usize }
pub enum Stage { Normalize, Filter, Json, Collapse, Elide }
pub struct StageReport { pub stage: Stage, pub before: usize, pub after: usize }
pub struct Output { pub text: String, pub stages: Vec<StageReport>, pub elided: Option<Elided> }
pub struct Elided { pub full: String, pub hash12: String } // the caller stores `full` and fills in the path in the marker

/// Pure, deterministic, no I/O. Each stage keeps its result only if never_worse && pays;
/// lossy stages also need needles_survive. tokens = the caller's counter (o200k x1.35).
pub fn compact(input: &Input, cfg: &Config, tokens: &dyn Fn(&str) -> usize) -> Output;
```
```rust
// crates/harness/src/efficiency.rs
pub struct ReadLedger { /* path -> (sha256, len, range, tool_call_id) */ }
impl ReadLedger {
    /// Some(stub) only if the bytes hash equal AND `tool_call_id` is still present in history.
    pub fn check(&self, path: &Path, range: Range, bytes: &[u8], history: &[Message]) -> Option<String>;
    pub fn record(&mut self, path: &Path, range: Range, bytes: &[u8], tool_call_id: &str, truncated: bool);
    pub fn forget(&mut self, path: &Path); // write_file / str_replace on that path
}
pub struct LoopGuard { /* last (name, input_hash) run length, error streak per command hash */ }
impl LoopGuard { pub fn observe(&mut self, name: &str, input: &Value, is_error: bool) -> Option<Note>; }
```

### Stage order and policy per class
1. **Normalize** (Exec, Mcp, Web, Other): remove the full CSI/OSC set, collapse `\r` redraws to
   the last frame, trim trailing whitespace, collapse runs of 3+ blank lines to 1. Exec output
   only. Search is never normalized beyond ANSI, so `path:line:` lines stay intact.
2. **Filter** (Exec only, P1), keyed on the first command word after `cd X &&`.
   - VCS output gets passthrough plus format compaction only.
   - The filter for a test runner keeps every failure block whole.
3. **Json** (Exec, Mcp): only when the text is a single JSON value. Minify, then columnar for
   arrays of ≥3 objects sharing ≥80% of their keys. Lossless.
4. **Collapse** (Exec, Mcp, Web): runs of ≥3 identical lines become `<line>` plus
   `[x{N} identical lines]`. Refused if a marker-shaped line already exists.
5. **Elide** (Exec, Mcp, Search), when the result is still above `elide_tokens`.
   - Search-shaped text: contiguous prefix plus a count line.
   - Otherwise: head + tail + up to `needle_lines` needle lines from the middle.
   - Marker: `[elided N lines, M tokens; full output: <stash path>; read it with read_files offset/limit or code_search]`.
   - The full text goes to `<session dir>/stash/<hash12>.log`. It must live as long as the
     session; the terminal spill dir is pruned after a day, so it is not reused.

Fail-open:
- The call site wraps `compact` in `catch_unwind`.
- On a panic or a guard failure it logs `op=efficiency.fallback tool=.. stage=.. err=..` at
  ERROR and returns the original.
- The existing `BoundedOutputBuffer` cap stays as the outer limit. Order: process cap, then
  this pipeline, then redaction already done.

### Read cache (L3)
- **Hook:** inside `read_files` per file. The runner passes the history and the ledger through
  the tool context, or the check runs in the `Dispatch::Done` arm for `read_files`. Pick
  whichever keeps `ToolCtx` smallest at implementation.
- **Stub text:** `[unchanged since your read in tool call <id> (sha <8hex>); content is above. Pass fresh: true to read it again]`.
- **New parameter:** `fresh: bool` on `read_files`. It is a build-time schema change, so C3 holds.
- **Never stub:** a truncated read; a file written by `write_file` or `str_replace` since
  (`forget`); a read whose delivering message was compacted away. The last case falls out of
  the history check.
- **Sub-agents:** one ledger per `LlmRunner`, so children never see a parent's stubs.

### Telemetry (L6)
- **Harness tool line:** a new stderr line per tool result,
  `SAENGHARNESS_EFFICIENCY {"tool","class","raw","sent","stages":[...],"stashed"}`, next to
  `SAENGHARNESS_USAGE`.
- **Harness usage line:** add `schema_tokens`, `estimate` (the `context_tokens` value) and
  `prefix_break` to `SAENGHARNESS_USAGE`.
  - Break reasons: `compaction:<trigger>`, `trim_images`, `drop_unanswered`, `date`,
    `tool_unlock`, `extra_body_retry`.
- **Bot storage:**
  - Parse both lines in `crates/bot/src/harness.rs` (`USAGE_MARK` path).
  - Store them in new tables `call_usage` and `tool_usage` next to `turn_usage`
    (`crates/bot/src/turn_usage.rs`), same DB, same retention.
- **Reports:**
  - `diag tokens` and `!tokens` gain a cache-hit percent. It is normalized per U3: hit / prompt
    total, where the prompt total includes cache reads.
  - A new `saengharness diag waste` lists findings.
- **Detectors** (`crates/bot/src/waste.rs`; thresholds from codeburn, made configurable):

  | Detector | Rule |
  |---|---|
  | low cache hit | under 80% with ≥5 calls and ≥75k prompt tokens |
  | cache miss without a recorded break | provider eviction |
  | duplicate reads | same path ≥5 times with no edit in between |
  | junk-path reads | `node_modules`, `.git`, `target`, `dist` and similar, ≥3 times |
  | oversized results | `raw` ≥ `elide_tokens` that was not reduced; net-new, nobody has it |
  | retry loops | codeburn `countRetries` shape |

- **Live loop guard** in `run.rs`:
  - Identical consecutive call (name + input hash): append a `<system>` note at 4, stop the
    call at 8.
  - Same command failing: note at 3, stop at 5.
  - A successful edit resets the counters.
  - The note is appended, so C5 holds. The existing `write_todos` ladder stays.

### Config (`config.example.toml`, read as `keys::NAME`; passed to the harness as env, like `SAENGHARNESS_CONTEXT_TOKENS`)
```toml
[efficiency]
# Master switch; false = tool output reaches the model as before this subsystem.
enabled = true
normalize = true
command_filters = true
json_compact = true
collapse_repeats = true
# Tool output still above this many tokens is stashed and replaced by head/tail + error lines (0 = off).
elide_tokens = 4000
elide_head_lines = 40
elide_tail_lines = 30
elide_needle_lines = 40
# Unchanged re-read of the same file range returns a stub (read_files fresh:true bypasses it).
read_dedup = true
# Mask superseded tool results when compaction runs.
compaction_mask = true
# Identical consecutive tool calls: note at warn, refuse at stop (0 = off).
loop_warn = 4
loop_stop = 8
# Per-call and per-tool telemetry rows.
ledger = true
```
- Logging: `op=efficiency.stage tool=.. stage=.. before=.. after=..` at Debug, behind the
  existing `HARNESS_LOG_LEVEL` / `SAENGHARNESS_LOG_LEVEL`. Fallbacks log at ERROR. No new
  verbosity key is needed.

### Layer coverage map (required layers to files)

| Layer | Harness | Claude CLI | Files |
|---|---|---|---|
| 1 Behavior | rules pack + skills | same rules file | `assets/skills/{caveman,ponytail}/SKILL.md`, `assets/prompts/{backend_rules,sub_agent_rules}.md`, `crates/bot/src/skills.rs` (level filter) |
| 2 Schemas | audit, description trims, gateways | n/a | `crates/harness/src/tools/*.rs` descriptions, `prompt.rs` `FOLLOWUPS`, `crates/bot/src/craft.rs` pattern, `src/harness_builtins.rs` |
| 3 File/code context | ReadLedger, references/impact/name-path, opt-in skeleton | P2 hook | `tools/files.rs`, `crates/harness/src/efficiency.rs`, `crates/common/src/codegraph.rs`, `codegraph/folded.rs`, `crates/bot/src/mcp_memory.rs` |
| 4 Output pipeline | `compact_tool_output` | P2 PostToolUse | `crates/common/src/efficiency/*`, `run.rs:1369-1421` |
| 5 Compaction | mask at boundary, optional stride | n/a | `compact.rs:393,710,953` |
| 6 Telemetry | lines + guard | per turn (existing) | `run.rs`, `crates/bot/src/{harness.rs,turn_usage.rs,usage_report.rs,waste.rs}`, `src/main.rs` (`diag`) |

### Licenses and attribution
- **Apache-2.0 ports** (rtk CLI/text, lean-ctx, headroom, mcp-compressor, caveman ≥3.0): keep
  the NOTICE text, mark modified files, and list each in `docs/third-party-notices.md`.
- **MIT ports** (tokenade, Chisle, kompact, compressmcp, code-review-graph, codeburn, ponytail,
  token-efficiency): include the copyright line in `docs/third-party-notices.md`.
- **Never copy:** rtk engine/proxy (BUSL-1.1) or the serena app (GPL-3.0+). Ideas only.
- Inferred, not legal advice: Apache/MIT code inside the shipped binary is fine
  with notices kept.

---

## 5. Phased roadmap

Each item lists its files and the unit test that proves it. Tests are written first and must
fail for the predicted reason before the fix. Per the repo's done criterion, only the touched
packages' tests run.

### P0: high ROI, low complexity
- **P0.1 Measure first.**
  - Add the `SAENGHARNESS_EFFICIENCY` line and the `schema_tokens`, `estimate` and `prefix_break`
    fields; the `call_usage` and `tool_usage` tables; cache-hit percent in `diag tokens`.
  - Answer U1-U3.
  - Files: `run.rs` (Finish arm ~660-680, Done arm 1369, `prefix_break` set at 1004-1034 and
    1454), `crates/bot/src/{harness.rs,turn_usage.rs,usage_report.rs}`.
  - Tests:
    - `crates/harness/tests/agent_loop.rs`: the line carries raw/sent; a compaction step sets
      `prefix_break`.
    - Bot: the `turn_usage` module tests round-trip the new rows.
    - Cache-hit percent with OpenAI-style and Anthropic-style input.
- **P0.2 Output pipeline core.**
  - Normalize, collapse and elide with stash, guards and the tool policy, wired at
    `Dispatch::Done`.
  - Files: `crates/common/src/efficiency/{mod,normalize,collapse,elide}.rs`,
    `crates/harness/src/efficiency.rs`, `run.rs:1369-1421`, `config.example.toml`.
  - Tests: `crates/common/tests/efficiency.rs` over fixtures in
    `crates/common/tests/fixtures/efficiency/` (redacted real output: cargo build error, cargo
    test fail, npm install, progress bar, code_search hits, JSON). For each fixture:
    - never larger;
    - every needle line of the input is in the output, or the output carries a stash marker
      and the needle is in the head, tail or rescued lines;
    - idempotent: `compact(compact(x)) == compact(x)`;
    - deterministic;
    - `collapse::expand` inverts `collapse`;
    - Exact-class tools are unchanged byte for byte.
  - Harness test: the stash file content equals the raw text.
- **P0.3 Read dedup stub.**
  - `ReadLedger` and `fresh: true`.
  - Files: `tools/files.rs`, `crates/harness/src/efficiency.rs`, `run.rs` (forget on
    `write_file`/`str_replace`).
  - Tests in `crates/harness/tests/tools_files.rs`:
    - second read gives a stub;
    - a write between reads gives full text;
    - after compaction removes the first read, full text;
    - a truncated read is never stubbed;
    - `fresh` bypasses the stub;
    - a sub-agent ledger is separate.
- **P0.4 Prefix-stability test.** An integration test in `agent_loop.rs` with the existing fake
  provider: across a run with tool results and no compaction, the messages of request N are a
  byte prefix of the messages of request N+1, and the system and tools are equal. This guards
  C1-C5 for every later change.
- **P0.5 Behavior texts** (owner decisions D3, D4).
  - Ponytail v5 text (-3.1 KB).
  - Caveman 3.2 wording: clarity first, harness status-line carve-out, keep existing comments.
  - Token-efficiency's 3 lines into the token-discipline sections.
  - Move the on-demand reverse-engineering block out of `backend_rules.md` into a skill loaded
    by name.
  - Files: `assets/skills/{ponytail,caveman}/SKILL.md`,
    `assets/prompts/{backend_rules,sub_agent_rules}.md`, `crates/bot/src/rule_check.rs` if the
    `ponytail:` marker changes, `docs/third-party-notices.md`.
  - Tests: existing rules and skills tests; a size assertion on the rules pack (bytes ≤ new
    budget).
- **P0.6 Live loop guard** (`run.rs`, `crates/harness/src/efficiency.rs`).
  - Tests in `agent_loop.rs`: the 4th identical call gets a note, the 8th is refused, an edit
    resets the counters.

### P0 implementation notes (orchestrator, 2026-11-29, after approval)
Clarifications fixed before the briefs; they do not change the approved behavior.
- Work items: TE.W1-W6 in root `TODO.md`. W1 (common pure pipeline), W2 (texts), W3 (telemetry +
  P0.4) run in parallel; W4 (wiring), W5 (read dedup), W6 (loop guard) run after, in that order,
  because each touches `run.rs`.
- Guards per stage: Normalize is lossless and cosmetic, so it needs only `never_worse`. Collapse
  needs `never_worse && pays`. Elide needs `never_worse && pays && needles_survive`.
- Recovery handle: `Input` carries `stash_dir: Option<&str>` (the display path). `compact` writes
  the whole marker itself, `<stash_dir>/<hash12>.log`, `hash12` = first 12 hex of sha256 of the
  full text. Without a `stash_dir` the Elide stage is skipped (no lossy cut without a handle). The
  caller writes `Elided.full` to that path.
- The Json stage and `json.rs` wait for P1.2; P0 has no `Stage::Json`.
- Normalize per class: Exec gets all four steps (ANSI, `\r` last frame, trailing whitespace,
  blank runs); Mcp, Web and Other get ANSI, trailing whitespace and blank runs; Search gets ANSI
  only; Exact gets nothing.
- Needle cap: middle needle lines past `needle_lines` stay only in the stash; the marker counts
  them (`; K more error lines in the stash`), and `needles_survive` accepts exactly that case.
- leanrea (D3) becomes a multi-file embedded skill (bundled), so the harness `skill` tool and the
  Claude `Skill` tool both list it (`docs/skills.md` Harness/Claude listing); agy loses it.
- `docs/third-party-notices.md` entries for W1 are added
  by the orchestrator after the merges (one writer per file while items run in parallel).
- `SAENGHARNESS_EFFICIENCY` is emitted from W3 with `raw == sent` and empty `stages`; W4 adds
  `class` and the real `sent`/`stages`/`stashed`.
- `[efficiency] ledger` (W3) gates only the bot's `call_usage` / `tool_usage` writes; the
  harness always prints both lines. W4 adds the other `[efficiency]` keys.

### P0 as built (orchestrator, 2026-11-29)
Deviations from the text above, each reviewed; feature doc [efficiency](../efficiency.md).
- Stash: a sub-agent writes `<thread>/stash/`, not its own session dir (`agents/**` is
  agent_state, unreadable to most roles); path absolute with forward slashes.
- `ToolClass::of`: only the known host bundles are Mcp; any other `<server>__<tool>` is Other.
  Other gets ANSI strip only (not trailing whitespace and blank runs as the notes above say):
  unknown output may need its whitespace.
- `op=efficiency.fallback` carries `tool=` and `err=` but no `stage=`: the `catch_unwind`
  wraps the whole `compact`, so the failing stage is not known there.
- `drop_unanswered` is reported from the pre-loop drop (the in-loop call is a no-op).
- Read dedup: key = (display path, sha256 of the delivered entry), stub only while the
  delivering tool message is still in history with the same hash; `read_files fresh: true`.
- Loop guard: `write_todos`, `task_output`, `browser`, `computer_use`, `computer__*` exempt
  (polled with identical input); failing-command thresholds 3/5 are constants; a non-error
  `agent`/`send_message`/`merge_branch` result also resets the failure streak; a refused call
  still counts toward the run; `loop_warn = 0` or `enabled = false` turns the whole guard off.

### P1: core infrastructure
- **P1.1 Command filters:** git status/diff/log, cargo build/test/clippy, pytest, npm/pnpm,
  docker build, with the VCS-owner rule. Files: `crates/common/src/efficiency/filters/*.rs`.
  Tests: per-fixture floor ≥20% saved, every failure block kept whole, git output never treated
  as an error log.
- **P1.2 Lossless JSON:** text-level minify plus columnar encoding. Files: `json.rs`. Tests:
  decode(encode(x)) equals x as a `serde_json::Value`, big integers byte-exact, a heterogeneous
  array passes through.
- **P1.3 Tool schema diet.**
  - Assert the total schema tokens ≤ a budget in a harness test (like `bot/tests/computer.rs:95`).
  - Shorten the multi-paragraph descriptions (`edit.rs:1024`, `session_tools.rs:32`,
    `terminal.rs:1098`, `search.rs:1001`) and `FOLLOWUPS` (`prompt.rs:29`).
  - Move computer and rust_anything behind the find/schema/call gateway.
  - Add mcp-compressor's missing-fields error carrying the schema.
  - Files: those, `crates/bot/src/craft.rs` pattern, `src/harness_builtins.rs`.
- **P1.4 Compaction masking:** superseded results (read then edit of the same path, identical
  re-run) and old oversized results become stash pointers inside `compact_messages`. Errors
  are never masked. Files: `compact.rs`. Tests: `crates/harness/tests/compact_history.rs`.
- **P1.5 Waste detectors:** `crates/bot/src/waste.rs`, `saengharness diag waste` (`src/main.rs`).
  Tests: one per detector, including the edit-aware duplicate-read negative case.
- **P1.6 Date freeze:** keep the session's creation date in the system prompt and append a
  one-line date note to the turn only when the day changed. Files: `prompt.rs:300`,
  `run.rs:~894`. Tests: `crates/harness/tests/system_prompt.rs` checks that a resumed session
  on a new day keeps the system bytes.

### P2: advanced intelligence
- **P2.1 `find_references` tool** over `codegraph::callers_of`: a snippet window per call line
  plus a Serena-style shorten-ladder (snippets, then lines without code, then per-file counts,
  then a total). Files: `crates/common/src/codegraph.rs`, `crates/bot/src/mcp_memory.rs`.
- **P2.2 `impact_of`:** reverse BFS over `calls`, depth 2, max 500 nodes, with an ambiguity
  flag for unresolved names.
- **P2.3 Name-path unfold:** `Class/method`, `[i]` overloads, `depth` for children. File:
  `codegraph/folded.rs`.
- **P2.4 Opt-in skeleton read:** `read_files {mode: "skeleton"}` from the codegraph outline,
  with a recovery footer. Never the default.
- **P2.5 Lossy extras:** template collapse (lean-ctx) and the coverage-knee middle cut
  (tokenade), both stash-backed.
- **P2.6 Stride pruner between compactions:** old tool results become head/tail plus a stash
  pointer in jumps of 16 messages, keeping the newest 8, applied only when
  `worth_rewriting(saved, prices, remaining=3)` holds. Default off.
- **P2.7 Claude CLI PostToolUse hook** reusing `common::efficiency`, after U4 is confirmed.
- **P2.8 Auto-tuning from the ledger:** turn off a filter for a command whose stash is read
  back more than X% of the time. Suggest `elide_tokens` per profile.

### Rejected, with reasons
- **Crate dependencies on any scouted repo:**
  - rtk CLI: private modules and rusqlite 0.43.
  - rtk-engine: BUSL-1.1.
  - headroom-core: rusqlite 0.43 and `arbitrary_precision`.
  - lean-ctx: rusqlite 0.41, blake3, moka.
  - tokenade: rusqlite 0.32, tree-sitter 0.26, tiktoken-rs 0.11, toml 0.8.
  - mcp-compressor: rmcp, axum, shrinkfit.
- pxpipe: exact identifiers corrupt, text-only providers, 5-11 s first byte at 32-96 images.
- kompact `content_compressor`, `observation_masker`, `cache_aligner` and `schema_optimizer`:
  they rewrite history or the tool list per request, or are lossy on prose.
- Code skeletons applied silently (kompact `code_compressor`) and comment stripping: they break
  exact-match edits.
- lean-ctx entropy/cognitive/mdl modes and tokenade's read-mode ladder: research-grade; the
  author states aggressive brevity hurts coding.
- tokenade command rewrite (`git status` to porcelain): a silent format change.
- TOON encoding: a new dependency, no measured gain, and the model must know the format.
- headroom Kompress (ONNX, model of unknown license, weak Thai segmentation).
- A serena LSP client: heavy runtimes per language.
- A per-turn style reminder (caveman): it costs every turn, and Saengharness has one rules channel.
- api-proxy rewriting of tool results: diverges from the harness history and breaks the cache.

### Decisions for the owner (defaults proposed)
- **D1** `elide_tokens = 4000`, head 40 / tail 30 / needles 40 lines. Today the limit is
  effectively 50k chars.
- **D2** Lossy stages only for the Exec, Mcp and Search classes. `read_files`, edit tools and
  agents are never touched.
- **D3** Move the reverse-engineering (leanrea) block out of `backend_rules.md` into an
  on-demand skill. It is in every thread today although it is labeled on-demand.
- **D4** Ponytail v5 text; keep the `ponytail:` comment marker (no `rule_check.rs` change) or
  switch to `shortcut:`.
- **D5** Stride pruner (P2.6) off by default.
- **D6** Claude CLI coverage waits for U4.

---

## 6. Verification and benchmark plan

### Per-module checks (unit, touched packages only)
- `cargo test -p common --test efficiency`: fixture floors, guards, idempotence, inverse
  functions, Exact-class bytes unchanged.
- `cargo test -p harness --test agent_loop efficiency`: telemetry lines, loop guard,
  prefix-stability (P0.4).
- `cargo test -p harness --test tools_files read_dedup`: stub rules.
- `cargo test -p harness --test compact_history mask`: superseded masking, errors kept.
- `cargo test -p harness --test system_prompt date`: date freeze.
- `cargo test -p bot waste` and `cargo test -p bot turn_usage`: detectors and new rows.
- Every commit: `cargo xtask check-config` (new keys),
  `cargo xtask gate`.

### Offline benchmark (new, deterministic)
- **Command:** `cargo xtask efficiency` (documented in `docs/dev-scripts.md`). It runs
  `common::efficiency::compact` over every fixture and prints one line per fixture plus a
  total. Exit is non-zero if any fixture is larger than before or loses a needle line.
  - Line format: `fixture raw_tokens sent_tokens saved% stages`.
- **Corpus:** `crates/common/tests/fixtures/efficiency/`. Real outputs captured on this machine
  and redacted per AGENTS.md: emails, ids and tokens removed.
  - Commands: cargo build/test/clippy, git status/diff/log, pytest, npm/pnpm install,
    docker build, a code_search run, `craft_call` JSON, a Windows `\r` progress bar.

### Live A/B (manual, owner-run)
- Run the prompt-eval suite (`docs/prompt-eval.md`, `assets/prompt-eval-suite/`) twice on the
  same profile: `[efficiency] enabled = false`, then `true`.
- Compare from `turn_usage` / `call_usage` / `tool_usage`:
  - billed tokens per solved task;
  - tool-result share of prompt tokens;
  - cache-hit percent per call;
  - number of stash read-backs;
  - retries and loop-guard firings;
  - rubric scores.
- **Pass:** billed tokens -20% or more on exec-heavy tasks, cache-hit percent not lower, rubric
  delta ≥ 0, no task that failed only in the `true` run.
- **Cache check:** in `call_usage`, every cache miss after step 1 must carry a `prefix_break`
  reason or be a provider eviction. A miss with neither is a C1-C5 violation and blocks the
  rollout.

### Docs to update with each change (repo rule)
- New `docs/efficiency.md` (feature page), a README index row (Agent harness), `docs/harness.md`
  (tool results, read_files `fresh`), `docs/token-usage.md` (new tables, cache-hit percent,
  `diag waste`), `docs/config.md` (keys), `docs/third-party-notices.md`.
