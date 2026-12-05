# claude backend over the Agent SDK protocol (+ tool trimming for every CLI backend)

Owner 2026-12-05: rewrite the `claude` backend to drive the `claude` CLI the way nightly-labs/openbot does
(`@anthropic-ai/claude-agent-sdk`, `src/backend/claude-client.ts`), re-implemented in Rust, no Node. Not ACP.
Also plan: trim CLI tools per backend (claude / codex / grok / gemini) within each vendor's terms.
Reference clone: `F:/1/_TypeScript/openbot` (PolyForm Noncommercial: port behaviour, never paste code).

## Goals
- G1 One long-lived `claude` process per turn speaking the SDK control protocol: `--input-format stream-json
  --output-format stream-json --verbose --permission-prompt-tool stdio` (flags to confirm by spike),
  prompt as a `user` message on stdin, `control_request`/`control_response` both ways.
- G2 Client-side `can_use_tool`: every tool permission request is answered by the bot (allow / deny + message),
  replacing `--dangerously-skip-permissions`-style blanket allow where the profile asks for it.
- G3 Control requests the bot sends: `initialize` (hooks, MCP servers, system prompt additions),
  `interrupt` (timeout, owner cancel), `set_model`, `set_permission_mode`; model list from the init answer.
- G4 Same outputs as today: reply text, usage (`result.usage`, `modelUsage`), session id for `--resume`,
  compaction notice (`compact_boundary`), live progress from `assistant`/`tool_use` events.
- G5 Tool trimming (below): one config per backend, documented vendor switches only.
- G6 Keep every existing feature of `docs/claude.md` (accounts, rollover, handoff usage, session limit, MCP
  config, `--add-dir`, autocompact): the rewrite changes the transport, not the product.

## Non-goals
- Grok backend (`grok agent stdio`, ACP via `agy/acp.rs` + flavor) and ChatGPT backend (`codex app-server`):
  later designs, after this one ships. Listed in Roadmap.
- Anvil providers (`grok`, `chatgpt`, `cc`, ... in `docs/grok.md`, `docs/chatgpt.md`): out of scope, never
  touched by this or the follow-up backend designs (owner 2026-12-05). Only the new CLI backends count.
- In-process SDK MCP servers (`createSdkMcpServer`): the bot keeps its external MCP servers.

## Design: protocol client
- New `crates/bot/src/claude/sdk.rs`: `SdkClient<R: BufRead, W: Write>` (same shape as `agy/acp.rs`):
  - writes `{"type":"user","message":{"role":"user","content":[...]}}` and
    `{"type":"control_request","request_id","request":{"subtype":...}}`;
  - reads stdout lines: `system` (init: session id, tools, model, MCP status), `assistant`, `user`
    (tool results), `stream_event` (partial), `result` (end of turn), `control_request` from the CLI
    (`can_use_tool`, `hook_callback`, `mcp_message`), `control_response` to its own requests.
  - unknown subtype from the CLI: `control_response` error, logged.
- `claude/permission.rs`: policy for `can_use_tool` = profile rule (allow all | deny list | ask owner later),
  returns `{"behavior":"allow","updatedInput":..}` or `{"behavior":"deny","message":..}`.
- `claude/run.rs`: `turn()` switches to `SdkClient`; `stream.rs` parsers reused for `assistant`/`result`.
  Old one-shot `-p` path kept behind `CLAUDE_TRANSPORT = "print"` until the SDK path is proven (default
  `sdk`), then deleted in a follow-up.
- Timeout: `interrupt` control request, 5 s grace, kill tree (as `agy/acp.rs`).
- Logging prefix `claude: sdk ...` (`subtype`, `request_id`, `tool`, `decision`, `ms`); never prompt text.

## Design: tool trimming (all backends)
Rule: only switches the vendor documents for users of its own CLI; the unmodified CLI decides. No binary
patching, no prompt-injection to suppress tools, no proxying.

| Backend | Switch (documented) | OpenBot precedent |
|---|---|---|
| claude | `--disallowedTools` / `--tools` flags (or `disallowedTools` in init), plus `can_use_tool` deny | `disallowedTools`: Cron*, ScheduleWakeup, ListAgents, Workflow, ReportFindings, DesignSync, PushNotification, `Agent(statusline-setup)` |
| gemini (agy) | ACP `session/new` `_meta.antigravity.disabledTools` | `["schedule", "run_workflow"]` |
| grok | env switches only (`agent stdio` ignores `--tools`): `GROK_FEEDBACK_ENABLED`, `GROK_WORKFLOWS`, `GROK_TURN_SUMMARY`, `GROK_CLAUDE_SKILLS_ENABLED`, plus `GROK_IMAGE_GEN`, `GROK_VIDEO_GEN` (6 in `grok/features.rs`; last 2 added by [cli-tool-trimming](cli-tool-trimming.md)); `--deny <tool>` | set only when the user's config leaves the key unset |
| codex | `codex app-server -c key=value` config overrides (e.g. web search / feature flags; exact keys by spike) | `-c` overrides |

- Config keys (one per backend, `config.example.toml`, `keys::`): `CLAUDE_DISALLOWED_TOOLS`,
  `AGY_DISABLED_TOOLS`, later `GROK_DISABLED_FEATURES`, `CODEX_CONFIG_OVERRIDES`. Default = the OpenBot set.
- Terms check per vendor: Anthropic (Claude Code CLI flags are user configuration), Google Antigravity terms
  (clause "Do not abuse": unmodified runtime, supported interface: ACP `_meta` is the CLI's own field),
  xAI and OpenAI CLI config: user-side settings. Each design records the source line it relies on.

## Implementation plan
1. Spike: record a real `claude` SDK-mode exchange (init, one prompt with one tool use + `can_use_tool`,
   `interrupt`, `--resume`) to `tests/fixtures/claude_sdk/*.jsonl` (redacted); confirm flag names and
   subtypes; `docs/spikes.md` row.
2. `claude/sdk.rs` + `claude/permission.rs` + tests `crates/bot/tests/claude_sdk.rs` (scripted CLI:
   init, reply, tool permission allow/deny, unknown request, interrupt on timeout, result usage).
3. Wire into `claude/run.rs` behind `CLAUDE_TRANSPORT` (default `sdk`); existing `claude_*` tests green on
   both transports; `docs/claude.md` turn flow + log lines.
4. Tool trimming for claude (`CLAUDE_DISALLOWED_TOOLS`) and agy (`AGY_DISABLED_TOOLS` via ACP `_meta`);
   tests assert argv / session meta; `docs/claude.md`, `docs/agy.md`, `config.example.toml`.
5. Follow-up item: delete the print transport once the owner confirms the SDK path in daily use.

## Roadmap (separate designs)
- Grok backend: `grok --no-auto-update --permission-mode default agent stdio` through `agy/acp.rs` with a
  grok flavor (usage from `_meta.usage`, empty-answer error), sign-in by the CLI's device flow, env feature
  switches above.
- ChatGPT backend: `codex app-server` JSON-RPC client (`thread/*`, `turn/*`, `account/rateLimits/read`),
  sign-in `codex login --device-auth`, `-c` overrides.

## Risks
- Anthropic: driving the user's own logged-in `claude` CLI on the user's machine is how the official SDK
  works; the bot never reads the OAuth token. Shipping it as a product for other users would need an API key
  per Anthropic's Agent SDK guidance: the bot stays personal.
- The SDK control protocol is not a published spec; flag and subtype names come from the SDK and can change
  with a CLI release. Mitigation: spike fixtures + `CLAUDE_TRANSPORT = "print"` fallback.

## Deviations (drift review 2026-12-05)
- G3 partial: `initialize` is sent with no hooks/MCP/system-prompt extras; `set_model` and `set_permission_mode`
  exist in `claude/sdk.rs` but have no caller, and the init model list is not used for the dashboard. Reason:
  one process per turn, so the model and effort still go in argv (`--model`, `--effort`) as before.
  Unblock: a long-lived process or a dashboard model list from the CLI.
- `SdkClient<W>` takes the reader per call instead of `SdkClient<R, W>`: same seam for tests.
- Permission policy = allow all + deny list; no "ask the owner" mode yet (G2 later step).
- Default `CLAUDE_DISALLOWED_TOOLS` = OpenBot's set minus `Agent(claude-code-guide)` (absent from the recorded
  CLI 2.1.334 init lists).
- Log fields differ slightly between lines (`docs/claude.md` lists the actual ones).
- No live Discord turn on the SDK transport yet; covered by scripted-CLI tests and the recorded fixtures.

## Verification
- `cargo test -p bot --test all claude_sdk`
- `cargo test -p bot --test all claude` (whole claude group, both transports)
- `cargo test -p bot --test all agy_acp` (disabledTools meta)
- `cargo check -p bot --all-targets`; `cargo xtask check-config`, `check-lang`
- Manual: one Discord turn with a tool use on the test channel.
